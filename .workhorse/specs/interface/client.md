---
id: CLI
---

# Reference client

Applies to the [CLI](#cli), the reference command-line client of the [Operator Interface](../overview.md#operator-interface), and to the [definition checks](#definition-checks) it makes without a server.

## Borrowed terms

| term | meaning |
| --- | --- |
| gitignore pattern | a pattern selecting files to leave out, as defined in [git's gitignore documentation](https://git-scm.com/docs/gitignore) |

## Terminology

### CLI

`seedling-ctl`, the command-line program through which an [operator](../overview.md#operator) uses the Operator Interface, and through which a definition's author checks it.
Commands in this spec are written without the program name: `apps create` is `seedling-ctl apps create`.

## Client identity key

The CLI authenticates with an [Ed25519 key or a P-384 key](transport.md#borrowed-terms) held in a key file as a DER-encoded PKCS#8 private key ([RFC 5958](https://www.rfc-editor.org/rfc/rfc5958), with [RFC 8410](https://www.rfc-editor.org/rfc/rfc8410) for an Ed25519 key and [RFC 5915](https://www.rfc-editor.org/rfc/rfc5915) for a P-384 key).

The CLI MUST read the key file from the path given by its `--key-file` option.
Without the option, the CLI MUST use `seedling/client.key` under the user's [state directory](../platform/linux.md#per-user-state).
If the key file does not exist, the CLI MUST generate a P-384 key and write it there, creating missing parent directories.

The CLI MUST create the key file readable and writable by its owner only.
The CLI MUST refuse to load a key file that grants any permission to its group or to other users, and MUST report an error naming the file.

> [!NOTE]
> A distinct key file gives a caller a distinct identity, such as a co-located service that needs its own authorised key.
> A key can be generated at a chosen path and authorised before its first use.

## Server trust

The CLI MUST connect to the server at the address its `--endpoint` option gives, as `host:port`, where `host` is a hostname or an IP address literal.
The default endpoint is `[::1]:7891`.

With `--fingerprint`, the CLI MUST authenticate the server against that [fingerprint](transport.md#fingerprint) alone.

Without `--fingerprint`, the CLI MUST keep the fingerprints it trusts in the file `seedling/known_hosts` under the user's [state directory](../platform/linux.md#per-user-state).
Each line of the file is blank, a comment beginning with `#`, or an entry: an endpoint as given to `--endpoint`, a single space, and the fingerprint trusted for that endpoint.
Before each connection, the CLI MUST learn the server's fingerprint with a [fingerprint probe](transport.md#fingerprint-probe) and compare it with the file's entry for the endpoint.
If the file has no entry for the endpoint, the CLI MUST show the fingerprint, MUST connect only if the operator confirms it, and MUST then add an entry for it.
If the CLI cannot write the file, it SHOULD warn the operator and connect.
If the entry differs from the probed fingerprint, the CLI MUST refuse to connect, MUST report both fingerprints and the file's path, and MUST leave the entry unchanged.
If the file exists and cannot be read, the CLI MUST refuse to connect and MUST report the file's path.
The CLI MUST NOT write to a file it could not read.

## Shutdown

The CLI MUST put the local terminal into raw mode for a shell session, and MUST restore it when the session ends.
In raw mode, the CLI MUST pass every control character typed at the terminal, including the interrupt character, to the remote shell as input.
On SIGTERM during a shell session, the CLI MUST send ETX (`0x03`) on the session stream's stdin direction, then wait up to five seconds for the session to end.
If the session has not ended by then, the CLI MUST close the connection and exit with status 130.
When a shell session ends, the CLI MUST exit with the session's `exit_code`, or with status 255 where `exit_code` is `-1`.

On SIGINT or SIGTERM during a [port forward](#port-forward-statistics), the CLI MUST close the forward's control stream and exit.

On SIGINT or SIGTERM during an event subscription, or while following logs, the CLI MUST close the connection and exit.

## Event subscription

When the event stream or its connection is lost, the CLI MUST reconnect and subscribe again.
The CLI MUST wait between connection attempts, starting at one second and doubling after each failed attempt up to thirty seconds.
After a successful connection, the next wait MUST start again at one second.
If no connection succeeds within five minutes of the stream being lost, the CLI MUST exit with a non-zero status.
If the server refuses the subscription, the CLI MUST exit with a non-zero status without retrying.

## Event history

`events list` MUST show events from the [event history](events.md#event-history), with each one's time, type, app and actor, and its other members.
It MUST take a condition on each member `/events/list` takes other than `before`, and MUST take the time range as [`metrics query`](#metrics) does, except that a range is not required.
When the server has more events meeting the conditions than the CLI has shown, the CLI MUST say so.
`events filters` MUST list the apps and actors the event history [can be narrowed by](events.md#event-filters).

## Log display

`apps logs` MUST print one line per log entry, holding the entry's timestamp, its most specific source name, and its message.
The source name SHOULD be the first the entry carries of its instance, resource, app and infrastructure component.
An entry recording a runtime call SHOULD be marked by `>` between its source name and its message, and an entry carrying a script position SHOULD end with that position in parentheses.

With `--json`, the CLI MUST print each entry exactly as received, one per line.
The CLI MUST print a line that is not a JSON object exactly as received.

## Port forward statistics

While a port forward is active, the CLI MUST count the bytes relayed in each direction.
For a TCP forward, it MUST count the connections opened and the connections active.
For a UDP forward, it MUST count the datagrams relayed in each direction, and the datagrams dropped for exceeding the [maximum datagram size](port-forwards.md#borrowed-terms).
When the forward ends, the CLI MUST print a summary of these counts to standard error.

## Action and shell parameters

`apps action <app> <name> [key[=value]]...` invokes an action, and `apps shell <app> <name> [key[=value]]...` opens a shell, with the parameters given after the name.
In both, a `key=value` argument MUST become the parameter `key` with the string value `value`, split at the first `=`.
A bare `key` MUST become the parameter `key` with the JSON boolean `true`.

`apps cancel-action <app>` MUST [cancel](actions.md#cancellation) the app's lifecycle operation.

`apps gate run <app> <gate>` MUST [run](app-control.md#gate-runs) the named gate.

## Definition sources

`apps create <app> <source>` and `apps update <app> <source>` MUST each take a definition.
`templates create <name> <source>` MUST take a definition, and `templates update <name> [<source>]` MAY take one, leaving the template's definition unchanged when none is given.
In each, `--ref <reference>` MAY stand in place of the source.
The CLI MUST refuse a command that gives both a source and `--ref`.

The CLI MUST send a definition as [definition sources](definitions.md#definition-sources) define, by the form of the source.

| source | sent as |
| --- | --- |
| a path to a file | a bundle holding the file under its own name and a [metadata file](../language/bundle.md#metadata-file) whose only field is `script`, naming that file, as `bundle` |
| a path to a folder | the folder as `bundle`, read as [Definition folders](#definition-folders) specifies |
| `https://github.com/<owner>/<repo>/tree/<ref>/<folder>` | the named folder at the named branch, tag or commit as `bundle` |
| `--ref <reference>` | the reference as `reference`, for the server to fetch |

For a GitHub URL, the CLI MUST resolve the branch, tag or commit to a commit, download the folder at that commit itself, and send `origin` with `url` set to the URL as given and `revision` set to the commit's id.
Where the URL's path could split into a ref and a folder in several ways, the CLI MUST try the shortest ref first.
The CLI MAY authenticate to GitHub with the token in the `GITHUB_TOKEN` environment variable.
The CLI MUST stop downloading, report an error and send no request, once it has received more than 50,000,000 bytes (50 MB) of the repository archive, counted as downloaded, before decompression.
The CLI MUST report an error and send no request when the repository archive holds more than 100,000 entries that are neither regular files nor directories, or decompresses to more than 4 GiB.
The CLI MUST report an error and send no request when the folder holds no files, or when an entry the CLI reads from the downloaded archive is not a regular file or directory, or lies outside the repository.

The CLI MUST report an error and send no request when a path to a file names a file called `seedling.toml`, or one whose name is not valid UTF-8.

> [!NOTE]
> Downloading the folder on the client means the host needs no access to GitHub.

> [!NOTE]
> The archive holds the whole repository at the commit, not only the folder, so its limit is far above the bundle's own.
> The limits bound the memory and time a download can take while leaving room for a large repository.

> [!NOTE]
> Sending a file under its own name means its script errors name the file its author wrote, and an [export](#definition-export) gives that file back.

## Definition folders

When reading a folder, the CLI MUST leave out version-control metadata directories, such as `.git` and `.jj`, and anything a `.seedignore` file in the folder or one of its subfolders excludes, read as gitignore patterns.
If a symlink or other non-regular file is not left out, the CLI MUST report an error naming it and send no request.

### Include assembly

When the folder's [metadata file](../language/bundle.md#metadata-file) has an `include` table, the CLI MUST assemble the bundle from each key's source:

- where the source names a regular file, the CLI MUST place its contents at the key's bundle path;
- where the source names a directory, the CLI MUST read it as it reads a definition folder, and place each file it yields at the key's bundle path joined with the file's path relative to the directory.

The include boundary is the directory within which every source the CLI reads lies:

- for a folder on disk, the nearest directory at or above the folder that holds a `.git` or `.jj` entry, or the folder itself where none does;
- for a GitHub URL, the root of the repository at the resolved commit, from which the CLI MUST read each source at that same commit.

A key's source path is the folder's path relative to the include boundary joined with the key's value, read with `/` as its separator, and normalised lexically as a [bundle path](../language/bundle.md#bundle-paths) is.
A key's source is out of bounds when its value is absolute or contains a null byte, when its source path rises above the include boundary at any `..` segment during normalisation, or when a segment of its source path names a version-control metadata directory, such as `.git` or `.jj`.
The CLI MUST NOT read a source that is out of bounds.

The CLI MUST report an error naming the key and send no request when a source it reads:

- is reached from the include boundary through a symlink, or is itself a symlink or anything other than a regular file or a directory;
- is a directory that yields no file, or yields a file named `seedling.toml` at any depth.

Where the folder itself holds files at or beneath a key's bundle path, once `.seedignore` exclusions are applied, the CLI MUST use the folder's files when the key's source is out of bounds or names nothing.
Otherwise, the CLI MUST report an error naming the key and send no request unless the folder's files there have the same paths and contents as the files the source yields.

Where the folder holds no file at or beneath a key's bundle path, the CLI MUST report an error naming the key and send no request when the key's source is out of bounds or names nothing.
An [included file](../language/bundle.md#included-file) MUST be placed in the bundle whether or not a `.seedignore` pattern in the folder matches its bundle path.

> [!NOTE]
> Confining sources to the repository means a definition read from a GitHub URL and the same definition pushed from a clone of that repository assemble from the same files, and a badly written `include` cannot reach past the repository on either path.

> [!NOTE]
> Only the folder's own metadata file is read, so a `seedling.toml` in a shared directory is refused rather than copied in where it would look as though it applied.

> [!NOTE]
> Using the folder's own copy where the source is out of bounds or absent lets an [exported](#definition-export) bundle be pushed again as it stands, wherever it was exported to, while a stale copy is caught whenever its source can be read.

## Parameter changes

`apps params set <app> [name=value]... [--unset <name>]...` MUST send every change it is given in one [parameter change](params.md#parameter-changes) request.
Each `name=value` argument MUST set the parameter `name` to the string `value`, split at the first `=`, and each `--unset name` MUST unset the parameter `name`.

`apps update` MUST accept parameter changes alongside the definition, as `--set name=value` and `--unset name`, each of which MAY be repeated, and MUST send them as `params` in the one [update](apps.md#update) request.

The CLI MUST report an error and send no request when an argument that sets a parameter has no `=`, when one command changes the same parameter more than once, or when `apps params set` is given no change.

## Seed rotation

`apps seed rotate <app>` MUST send a [seed rotation](app-control.md#seed-rotation) request only when given `--yes`.
Without it, the CLI MUST send no request, and MUST report that every value derived from the app's seed will change and every workload holding one will restart.

## Definition export

`apps export <app> <folder> [--generation <n>]` MUST write the app's [definition bundle](../overview.md#definition-bundle) at generation `n`, or at the current generation, into `folder`, reproducing the bundle's files exactly.
`templates export <name> <folder>` MUST write the template's definition bundle into `folder` likewise.
For either command, if `folder` exists and is not empty, the CLI MUST report an error and write nothing.
If a path in the bundle is absolute, or has an empty or `..` segment, the CLI MUST report an error and write nothing.

## Definition packing

`definitions pack <source> [file]` MUST write the bundle that `source` yields, read and assembled as a definition source sent as `bundle` is, to `file` as the layer of a [definition artefact](definitions.md#fetching): a gzip-compressed tar archive whose root is the bundle root, holding only regular files and the directories containing them.
`source` MUST be a path to a file, a path to a folder, or a GitHub URL, as [definition sources](#definition-sources) give them.
When `file` is not given, the CLI MUST write to `bundle.seed.tgz` in the current directory.
The CLI MUST write `file` under the name given, whatever its extension.
The CLI's help for the command MUST name `.seed.tgz` as the conventional extension for a packed bundle.
If the file to write exists, the CLI MUST report an error and write nothing.
The CLI MUST apply every [bundle rule](definitions.md#bundle-rules) to the bundle, and MUST report an error naming the offending path or field and write nothing when one is broken.
Once it has written `file`, the CLI MUST report the bundle's declared [Seedling version requirement](../language/bundle.md#seedling-version-requirement), where it declares one, as the text to give the `vnd.bes.seedling.versions` annotation.
Packing the same bundle twice with the same CLI MUST write the same bytes.

> [!NOTE]
> `.seed.tgz` is the conventional extension for a packed bundle, as `.seed.rhai` is for a standalone script: it tells a packed bundle apart from other gzipped tar archives, and from a script, by name alone.
> The default name uses it, so packing needs no name for a single bundle.

> [!NOTE]
> A packed bundle is pushed to a registry with a general-purpose OCI tool, so the CLI holds no registry credentials of its own.
> Writing the same bytes for the same bundle gives an unchanged definition the same digest when it is published again.
> A host refuses a fetched bundle whose annotation differs from its declared requirement, so reporting the requirement lets it be carried to the push unchanged.

## Definition checks

`definitions check <source>` MUST check a definition without connecting to a server, using the evaluator of the Seedling version the CLI belongs to.
It MUST take its source in any form `apps create` takes, as [definition sources](#definition-sources) specifies, including `--ref <reference>` in place of the source.

For `--ref`, the CLI MUST fetch the bundle itself, as [fetching](definitions.md#fetching) specifies for the server, with its own Seedling version as the running version in [artefact selection](definitions.md#artefact-selection).
It MUST report an error and check nothing, making no request to a registry, when the reference breaks the rules [definition sources](definitions.md#definition-sources) give for a `reference`.
It MUST authenticate to a registry with the credentials the container engine of the user running it would use to pull images.

The CLI MUST check, in this order, and MUST stop at the first check that fails:

1. that the CLI's own Seedling version satisfies the bundle's [Seedling version requirement](../language/bundle.md#seedling-version-requirement), before any other part of the metadata is read;
2. that the bundle keeps the [bundle rules](definitions.md#bundle-rules);
3. that the script [evaluates](../language/overview.md#evaluation) without a script error;
4. that the [sample parameter values](#sample-parameter-values) pass [validation](params.md#validation).

The CLI MUST evaluate the script as the server evaluates an app's definition on [update](apps.md#update), with the sample parameter values in place of the app's stored values and the [check's host constants](#check-host-constants) in place of the host's.
It MUST NOT run any gate, gate check or action closure.

`definitions check` MUST accept each daemon option of the [engine limits](../runtime/engine-limits.md#limits), with the same name, default and meaning, and MUST evaluate within the limits so set.
It MUST refuse a value the daemon would refuse to start with, report an error, and check nothing.

> [!NOTE]
> A definition written for hosts whose daemons set their own limits is checked with those limits given, so that the check is neither stricter nor looser than those hosts.

### Check results

When the source cannot be read or fetched, or a check fails, the CLI MUST report the errors below and exit with status 1.
When every check passes, the CLI MUST exit with status zero.
When the CLI reports an error and checks nothing, because of an option it was given, it MUST exit with status 2.
It MUST print that error to standard error, and print nothing to standard output, with or without `--json`.

| kind | reported when | the error names |
| --- | --- | --- |
| `source` | the source cannot be read or fetched, for a reason no other kind covers | the cause |
| `version` | the version requirement is not satisfied, or no entry of a fetched image index is a candidate in artefact selection | the requirement and the CLI's version, or each entry's requirement and the CLI's version |
| `bundle` | the bundle breaks a bundle rule, or a fetched bundle's version requirement differs from its annotations | the offending path or field |
| `script` | evaluation fails | the script file and the line within it, as [script formation](../language/bundle.md#script-formation) specifies |
| `validation` | a sample parameter value is rejected | the rejecting parameter and its reason, with one error for each such parameter |

The location of an error is the file it lies in and, where it has one, the line within that file.
A `script` error lies at the script file and line where it arose, not where a function that raised it was called.
A `version` error about the bundle's own requirement, a `bundle` error about a field of the [metadata file](../language/bundle.md#metadata-file), and a `source` error naming a key of its `include` table, lie in the metadata file.
A `bundle` error about a path lies at that path, where it names a file in the bundle.
For a file source, the file MUST be given as the path the source names.
For a folder source, it MUST be given as the path the CLI read the file from, which for a file the folder holds is the path the source names joined with the file's bundle path, and for an [included file](../language/bundle.md#included-file) read from its source is the source's file.
For any other source, it MUST be given as the bundle path alone.

Without `--json`, the CLI MUST print each error to standard error on a line of its own.
An error with a location MUST begin with the file, then `:` and the line where it has one, then `: ` and the error's message.
The CLI MUST print each control character in an error, a line break among them, as an escape sequence, so that no error spans more than one line.

> [!NOTE]
> A definition controls the text of its own errors, such as a thrown message, and a reader of the output, such as a CI runner, acts on lines that begin a certain way.

With `--json`, the CLI MUST print to standard output a single JSON object, `{ "errors": [...] }`, holding one object per error, and an empty array when every check passes.

| member | type | meaning |
| --- | --- | --- |
| `kind` | string | the error's kind, from the table above |
| `message` | string | the error's message |
| `file` | string or null | the file of the error's location, or `null` where it has none |
| `line` | integer or null | the line of the error's location, or `null` where it has none |
| `parameter` | string or null | for a `validation` error, the rejecting parameter, and otherwise `null` |

> [!NOTE]
> The `file:line: message` form is the one editors and CI annotation matchers read from compilers.

### Sample parameter values

`definitions check` MUST accept `--set name=value`, which MAY be repeated.
Each MUST set the parameter `name` to the string `value`, split at the first `=`.
The CLI MUST evaluate the script with the parameters so set as its only stored parameter values, and MUST then validate them as [proposed values](params.md#proposed-values).
A sample value for a parameter the definition does not declare MUST fail validation, with a reason saying the parameter is not declared.

The CLI MUST report an error and check nothing when an argument to `--set` has no `=`, or when the same parameter is set more than once.

### Check host constants

`definitions check` MUST evaluate the script with each [host constant](../language/constants.md#host-constants) at its default below, unless an option sets it.

| constant | default |
| --- | --- |
| `AVAILABLE_THREADS`, `CPU_ARCHITECTURE` | the value the runtime would determine on the machine the CLI runs on, as [host constants](../language/constants.md#host-constants) specifies |
| `AVAILABLE_MEMORY` | undetermined |
| `HOST_HAS_IPV4`, `HOST_HAS_IPV6`, `NAT64_ACTIVE`, `HAS_SNAPSHOTS` | `false` |
| `NODE_NAME` | the empty string |
| `PROXY_SOURCE_SUBNETS` | `fd5e:0:0:ff00::/64` |
| `TIMEZONE` | `UTC` |

`definitions check` MUST accept `--const NAME=value`, which MAY be repeated, setting the host constant `NAME` to `value`.
The CLI MUST read `value` as the constant's type: a decimal integer for an integer constant, `true` or `false` for a boolean constant, subnets [`std::parse_ip_subnet`](../language/ip.md#subnets) accepts separated by commas for a subnet-list constant, and the text as given for a string constant.

The CLI MUST report an error and check nothing when `NAME` is not a host constant, when the same constant is set more than once, or when `value` is not of the constant's type or breaks the rules [host constants](../language/constants.md#host-constants) give for it.
A `TIMEZONE` value MUST be an [IANA time zone name](../language/constants.md#borrowed-terms).
A `PROXY_SOURCE_SUBNETS` value MUST hold at least one subnet, of either family.
While `AVAILABLE_MEMORY` is undetermined, the evaluation MUST fail where the script reads it, with a `script` error at the expression that reads it.

> [!NOTE]
> A definition that branches on the host is checked for each kind of host it will run on by running the check once per kind, such as with `--const CPU_ARCHITECTURE=aarch64`.
>
> Reading the memory a runtime would see is part of the Linux runtime, which the CLI does not carry, so a check of a definition that reads `AVAILABLE_MEMORY` gives it with `--const` on every platform.
> Failing at the read, where the runtime fails the whole evaluation, lets a definition that never reads it be checked with no options, and points at the line that needs the value.

## Host checks

`host` MUST show the [host facts and checks](status.md#host-checks), with when the checks last ran, each check's result, and each instance's key and result for a check graded across instances.

## Infrastructure status

`infra status` MUST show each component of the [infrastructure status](status.md#infrastructure-status) with its state, software, version and image, and each of its instances with its name, version, image, when it started and whether it is serving.
For the mesh process, it MUST name the [libraries replaced since it started](status.md#infrastructure-status).
It MUST show what the server could not determine as undetermined.

## Reported checks

`apps checks <app>` MUST show the app's [reported checks](apps.md#reported-checks) grouped by Canopy application, each application headed by its type and status, with each check's source, name, result, reporting pod and when it was reported, marking each whose report has expired.
It MUST list each reporting pod with when its report was accepted and when it expires, and MUST mark each declared pod whose report the runtime does not hold.

## Metrics

`metrics list` MUST list the metrics the runtime samples, as [metric listing](metrics.md#metric-listing) reports them.
`metrics query <metric>` MUST show a metric's series over a range, as a [range query](metrics.md#range-queries) returns them.
It MUST take the range as `--since <duration>`, ending at the time of the query, or as `--from <time>` with an optional `--to <time>`, and MUST refuse to run when given both forms.
It MUST take a label value as `--label <key>=<value>`, repeatable, and the interval between points as `--step <duration>`.
It MUST show each series apart, headed by its labels, with each point's time, minimum, maximum and average.

## Registry tags

`registries tags <repository>` MUST list a repository's tags as [repository tags](definitions.md#repository-tags) does.

## Canopy

`canopy status` MUST show the [Canopy status](canopy.md#status).

`canopy enrol [<ticket>]` MUST [enrol](canopy.md#enrolling) the host with the ticket given, or with the ticket read from standard input when none is.
`canopy import [<export>]` MUST [import](canopy.md#importing) the export given, or the export read from standard input when none is.
Both MUST take the passphrase from the file `--passphrase-path <path>` (`-P`) names, with surrounding whitespace trimmed, or from `--insecure-passphrase <passphrase>`, and MUST refuse to run when given both.
Given neither, they MUST ask for the passphrase on the controlling terminal without echoing it, and MUST fail with an error saying how to give it when there is no terminal to ask on.

> [!NOTE]
> A ticket and an export are encrypted, so either is safe on a command line, where a passphrase would be kept in shell history.
> These are the passphrase options bestool's commands take.

While the host is enrolled, or the runtime [cannot read the registration](../runtime/canopy.md#unreadable-registration), `canopy enrol` and `canopy import` MUST send their request only when given `--yes`.
Without it, the CLI MUST send no request that changes anything, and MUST report the server identifier the new registration would replace, or that it would replace a registration that cannot be read, and, while the host has [accepted names](../runtime/canopy-dns.md#accepted-name), that they will stay published in Canopy and that this host will neither refresh nor withdraw them.

`canopy unenrol` MUST send an [unenrolment](canopy.md#unenrolling) request only when given `--yes`.
Without it, the CLI MUST send no request that changes anything, and MUST report that each app relying on Canopy will be faulted and that no certificate will be obtained or renewed through Canopy until the host is enrolled again, and, while the host has accepted names, that they will stay published in Canopy and that this host will neither refresh nor withdraw them.

`canopy export` MUST [export](canopy.md#exporting) the registration, writing the export alone to standard output, and the passphrase to standard error, saying to carry the two to the other host by separate channels.

### Canopy DNS names

`canopy dns status` MUST show the [DNS status](canopy.md#dns-status), with each mismatched address marked, and each hostname with its state, its apps, and the reason of its latest request where it has one.

`canopy dns addresses <address>...` MUST set the [DNS addresses](canopy.md#changing-dns-settings) to the addresses given, in order.
Given `--public` or `--local` in place of addresses, it MUST set them to the [suggested](canopy.md#dns-address-suggestions) public or local addresses, and MUST refuse to run when given addresses as well, when given both, or when the suggestion is empty.
Given `--clear` in place of addresses, it MUST set the DNS addresses to none.
While DNS publishing is on, it MUST send its request only when given `--yes`; without it, the CLI MUST send no request that changes anything, and MUST report that the host's [accepted names](../runtime/canopy-dns.md#accepted-name) will move to the addresses it would set.
After setting them, it MUST show the DNS addresses as set.

`canopy dns suggest` MUST show the suggested public and local addresses, and the commands that would set each.

`canopy dns retry <hostname>` MUST [retry](canopy.md#retrying-a-dns-name) the hostname.

`canopy dns enable` MUST turn [DNS publishing](canopy.md#changing-dns-settings) on.
`canopy dns disable` MUST turn DNS publishing off only when given `--yes`.
Without it, the CLI MUST send no request that changes anything, and MUST report that the host's [accepted names](../runtime/canopy-dns.md#accepted-name) will be withdrawn from Canopy and will no longer resolve in public DNS unless something other than Canopy publishes them, naming each of them.

## Mesh

`mesh status` MUST show the [mesh status](mesh.md#status), and `mesh nodes` MUST [list the nodes](mesh.md#listing-nodes) of the mesh, each with its description, mesh name, node type, route, the relays it is reached through and the node that admitted it, showing an `idle` node with when it was last connected and not as out of reach, marking those admitted by a revoked signer and those that are [dormant](../mesh/trust.md#dormant-node), with when each was last heard from.
`mesh nodes` MUST mark each [unread node](../mesh/trust.md#unread-node), and each node that the host takes to run a [version that does not work with its own](../mesh/wire.md#versions-that-do-not-work-together), and MUST NOT show either as out of reach.
`mesh nodes` MUST also mark a node that has addresses the host [leaves out](mesh.md#listing-nodes), naming the [network](../mesh/process.md#excluded-interfaces) that they lead over, and MUST show each of those addresses.
For such a node, `mesh nodes` MUST show the command that would give it an address and keep those it already has.
`mesh removals` MUST [list the removals](mesh.md#listing-removals) the host holds, each with its state and signers, and for one awaiting an operator the options that would start from its signer's choices.

Wherever a command shows a [long list](mesh.md#long-lists), the CLI MUST end it with how many more entries there are, where the server left any out.
For a node that a review would remove or leave removed unless it is chosen, that line MUST say so.

`mesh relaying` MUST show [how the host relays](mesh.md#status), with its rate now and its limit where it has one, and [each pair of nodes](mesh.md#listing-what-is-relayed) it is relaying for.

`mesh join [<ticket>]` MUST [redeem](mesh.md#joining) the ticket given, or the ticket read from standard input when none is.
`mesh invite` MUST [issue a ticket](mesh.md#issuing-an-invite), writing the ticket alone to standard output, with `--days` choosing how long it lasts, and when it expires to standard error.

| command | calls |
| --- | --- |
| `mesh status` | `/mesh/status` |
| `mesh nodes` | `/mesh/nodes/list` |
| `mesh describe <description>`, `mesh describe --clear` | `/mesh/describe` |
| `mesh addresses <node> [<address>...]` | `/mesh/nodes/addresses` |
| `mesh names [<name>...]` | `/mesh/names` |
| `mesh relaying` | `/mesh/status`, `/mesh/relaying/list` |
| `mesh relaying on` | `/mesh/relaying/set` |
| `mesh relaying off` | `/mesh/relaying/list`, `/mesh/relaying/set` |
| `mesh relaying limit <Mbit/s>`, `mesh relaying limit --clear` | `/mesh/relaying/set` |
| `mesh invite [--member] [--address <address>]... [--days <days>]` | `/mesh/invites/issue` |
| `mesh invites list` | `/mesh/invites/list` |
| `mesh invites cancel <id>` | `/mesh/invites/cancel` |
| `mesh join [<ticket>] [--confirm <node>]...` | `/mesh/join` |
| `mesh remove <node> [--retired] [--revoked] [--keep <node>]... [--keep-all] [--undo <node>]... [--undo-all]` | `/mesh/removals/review`, `/mesh/removals/add` |
| `mesh removals` | `/mesh/removals/list` |
| `mesh removals dismiss <node>` | `/mesh/removals/dismiss` |
| `mesh leave` | `/mesh/leave` |
| `mesh rotate-secret` | `/mesh/secret/rotate` |
| `mesh end-former-secrets` | `/mesh/status`, `/mesh/secret/end-former` |
| `mesh identities add [<ticket>]` | `/mesh/identities/add` |
| `mesh identities make-primary <node>` | `/mesh/identities/make-primary` |
| `mesh identities give-up <node>` | `/mesh/identities/give-up` |
| `mesh services list` | `/mesh/services/list` |
| `mesh services expose <name> <port>/<protocol> <target> [--target-port <port>] [--tag <tag>]... [--allow <node>]... [--allow-hosts] [--allow-all] [--no-compression]` | `/mesh/services/expose` |
| `mesh services change <name> [--target <target>] [--target-port <port>] [--tag <tag>]... [--no-tags] [--allow <node>]... [--disallow <node>]... [--allow-hosts] [--allow-all] [--allow-none] [--compression <on or off>]` | `/mesh/services/list`, `/mesh/services/change` |
| `mesh services unexpose <name>` | `/mesh/services/unexpose` |
| `mesh services offered <node>` | `/mesh/services/offered` |
| `mesh services find [--name <name>] [--tag <tag>]... [--protocol <protocol>] [--devices]` | `/mesh/services/find` |
| `mesh connections list [--node <node>] [--service <name>] [--direction <direction>] [--state <state>] [--from <time>] [--to <time>] [--limit <count>] [--before <id>]` | `/mesh/connections/list` |
| `mesh connections export [--node <node>] [--service <name>] [--direction <direction>] [--state <state>] [--from <time>] [--to <time>]` | `/mesh/connections/list` |
| `mesh discard` | `/mesh/discard` |
| `mesh replace-process` | `/mesh/process/replace` |

These commands MUST send the request that makes the change only when given `--yes`: `mesh services unexpose`, `mesh services change` where it takes a service away from any node, `mesh relaying off`, `mesh invites cancel`, `mesh remove`, `mesh removals dismiss`, `mesh leave`, `mesh identities give-up`, `mesh discard`, `mesh replace-process` and `mesh end-former-secrets`.
Without it, the CLI MUST send no request that changes anything, and MUST report the consequence.
For `mesh remove`, the CLI MUST ask for the [review](mesh.md#reviewing-a-removal) with the choices given, and MUST report, with or without `--yes`, everything it shows.
Where the node is an [unread node](../mesh/trust.md#unread-node) that is not known to be a [member](../mesh/overview.md#signer-and-member), and is not being removed as retired, the CLI MUST also say that this does [not settle what the node admitted and removed](../mesh/trust.md#retired-and-revoked-signers), and that a host running a newer version can settle it.
Given `--yes`, it MUST also be given `--review <review>`, the `review` value that the report without `--yes` showed, and MUST pass that value on.

A `<target>` is `_site/<name>` for a site service and `<app>/<service>` for an app's exported service.
`--allow-all` lets every node use the service, `--allow-hosts` every host node, and `--allow-none` no node but those given with `--allow` beside it.
The CLI MUST refuse a command given more than one of those three, or given `--allow` or `--disallow` with either of the first two.
For `mesh services change`, `--allow` and `--disallow` MUST add to and take from the nodes the service lists, and without `--allow-none` MUST be refused for a service that every node or every host node can use.
`mesh services expose` MUST say, on success, that no node can use the service yet where that is so.
`mesh services find` MUST report every node that could not be asked, whether or not it found anything, and MUST say that devices were not asked where `--devices` was not given.
`mesh connections export` MUST write the [export](mesh.md#connection-log-export) to standard output.

`mesh relaying off` MUST report, with or without `--yes`, each pair of nodes the host is relaying for, and that a pair with no other path is cut off from each other.
`mesh leave` and `mesh identities give-up` MUST show the peers [told of the departure](mesh.md#leaving), or that none was.
`mesh end-former-secrets` MUST report, with or without `--yes`, every node not known to hold the current secret and what [ending them](mesh.md#rotating-the-stealth-secret) means for it.
`--keep-all` MUST keep every node that the review lists as admitted, and `--undo-all` MUST undo every removal it lists.
Neither reaches a node that the review [leaves out](mesh.md#long-lists), which `--keep` and `--undo` MUST take by its node ID.
Where the other host has hosts that have not been confirmed, `mesh join` MUST list them with how many devices there are, MUST say that nothing has changed, and MUST exit with a failure and the command that would confirm them.

> [!NOTE]
> Passing the value along ties the change to what the operator read, and not to whatever has arrived since.

## Postgres

The CLI MUST offer a command for each [Postgres method](postgres.md), taking each request member as an argument or option:

| command | method |
| --- | --- |
| `postgres clusters list` | `/postgres/clusters/list` |
| `postgres clusters create <name>` | `/postgres/clusters/create` |
| `postgres clusters update <name>` | `/postgres/clusters/update` |
| `postgres clusters settings <name>` | `/postgres/clusters/settings`, taking `--set <setting>=<value>` and `--unset <setting>`, each repeatable |
| `postgres clusters restart <name>` | `/postgres/clusters/restart` |
| `postgres clusters upgrade <name> <major>` | `/postgres/clusters/upgrade` |
| `postgres clusters backup <name>` | `/postgres/clusters/backup` |
| `postgres clusters delete <name>` | `/postgres/clusters/delete`, taking `--unmap` |
| `postgres budget get` | `/postgres/budget/get` |
| `postgres budget set` | `/postgres/budget/set`, taking `--memory` and `--processors`, each a value or `default` |
| `postgres catalog list`, `add`, `remove` | `/postgres/catalog/list`, `/add`, `/remove` |
| `postgres databases list` | `/postgres/databases/list` |
| `postgres databases map <app> <database> <cluster>` | `/postgres/databases/map` |
| `postgres databases remap <app> <database> <cluster>` | `/postgres/databases/remap` |
| `postgres databases unmap <app> <database>` | `/postgres/databases/unmap` |
| `postgres held list` | `/postgres/held/list` |
| `postgres held drop <id>` | `/postgres/held/drop` |
| `postgres shell <cluster>` | `/postgres/shell` |

`postgres clusters restart`, `postgres clusters upgrade`, `postgres clusters delete`, `postgres databases remap`, `postgres databases unmap` and `postgres held drop` MUST send their request only when given `--yes`, and so MUST `postgres shell` for a `psql` session as a superuser.
Without it, the CLI MUST send no request that changes anything, and MUST report the consequence the [console](../web/console.md#postgres) states for the same action.

## Backups

`backups status` MUST show the [backup status](backups.md#status).
`backups run <type>` MUST [start a run](backups.md#running-a-backup) of the type and report the run identifier.

## About

These commands MUST work without connecting to a server and without a [client identity key](#client-identity-key).

| command | prints |
| --- | --- |
| `about` | the CLI's Seedling version, the addresses of Seedling's [source](../licensing.md#seedlings-licence) and of BES International, and the [licence notice](../licensing.md#licence-notice) |
| `about licence` | the full text of Seedling's licence |
| `about infrastructure` | the name, version, licence and address of each piece of [infrastructure software](../licensing.md#infrastructure-software-credits), one per line, in name order, saying where a version varies between hosts |
| `about packages` | the name, version and licence of every package of the [package listing](../licensing.md#package-listing), one package per line, in name order |
| `about package <name>` | the whole entry of each version of the named package in the package listing |

When the package listing holds no package of the name given, `about package` MUST report an error naming it and exit with a non-zero status.
