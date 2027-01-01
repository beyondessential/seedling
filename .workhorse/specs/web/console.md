---
id: UI
---

# Operator console

Applies to the browser application through which an [operator](../overview.md#operator) observes and controls a [host](../overview.md#host) by way of the [web interface](serving.md#web-interface).

## Terminology

### Console

The single-page application the web interface serves, through which an operator works with a host from a browser.

### Safety mode

The tier of controls a console currently enables: `read`, `write` or `dangerous`, in increasing order.

## Operator capabilities

The console MUST let an operator observe and control a host through its [Operator Interface](../overview.md#operator-interface) from a browser, without a terminal.
It SHOULD offer each Operator Interface operation the CLI offers, other than those this spec withholds and those a browser cannot carry out, such as listening on a local port for a port forward.
It MUST offer log streaming for both app workloads and the host's infrastructure components.

The console MUST let the operator list apps with their statuses, and see an app's status with its resources, faults, parameters, gates and actions.
It MUST let the operator register an app, update its definition, edit its definition's files, and deregister it.
It MUST let the operator create a [template](../interface/templates.md) and update its definition.
It MUST let the operator set and unset several of an app's parameters as one [change](../interface/params.md#parameter-changes), scale its deployments, set its priority, rotate its [seed](../interface/app-control.md#seed-rotation), view its generation history, and plan a change.
It MUST let the operator install an app, invoke its lifecycle actions, and run its gates.

The console MUST let the operator list, add and remove the hostnames on the container registry allowlist.

The console MUST let the operator list manual and discovered site ingresses, each kind apart from the other.
It MUST let the operator create, update and delete manual site ingresses.
It MUST let the operator attach and detach forward and redirect targets on manual and discovered site ingresses.
It MUST offer to delete each discovered site ingress that is [stale](../runtime/site-resources.md#sources).
It MUST show the status of each ingress discovery provider.
While ingress discovery is unhealthy, the console MUST warn the operator.

The console MUST let the operator list, create and delete site volumes of the managed, bind and snapshot kinds.
It MUST list the volumes apps export.
It MUST let the operator list, add, remap and remove external volume mappings.
It MUST list held volumes, and let the operator confirm a held volume's deletion.

The console MUST offer a Metrics page showing the host's name, the running Seedling version, how long the daemon has been up, the server's key fingerprint, and the form the host's [secret key](../runtime/secrets.md#secret-key) is kept in, as the [server status](../interface/status.md#server-status) reports them.
The Metrics page MUST also show the [host facts and checks](../interface/status.md#host-checks), with when the checks last ran, each check's result, and for a check graded across instances, each instance's key and result.

The Metrics page MUST graph the [host metrics](../runtime/metrics.md#host-metrics), the [Seedling metrics](../runtime/metrics.md#seedling-metrics) other than those the [Infrastructure page](#infrastructure) graphs, and the ingress metrics of site ingresses' hostnames, and the app detail view MUST graph the app's [metrics](../runtime/metrics.md#app-metrics) and the [ingress metrics](../runtime/metrics.md#ingress-metrics) of its hostnames, each as [graphs](#metric-graphs) specifies.

The operator MUST be able to collapse and expand each section of the Metrics page and of the app detail view under its heading.
Every section MUST be expanded when the page loads.

The console MUST show the operator the error of each request that fails.
It MUST NOT present a read that failed as an empty result.

## Navigation

Every view of the console other than [signing in](#signing-in) MUST show a sidebar that lists the console's pages under these sections, in this order.

| section | page | path |
| --- | --- | --- |
| Apps | Apps | `/` |
| Apps | Images | `/images` |
| Apps | Postgres | `/postgres` |
| Apps | Restarts | `/restarts` |
| Apps | Templates | `/templates` |
| Logs | Events | `/events` |
| Logs | Faults | `/faults` |
| Network | Services | `/services` |
| Network | Ingresses | `/ingresses` |
| Network | TLS certificates | `/certificates` |
| Network | Mesh | `/mesh` |
| Storage | Volumes | `/volumes` |
| Storage | Backups | `/backups` |
| System | Auth | `/keys` |
| System | Canopy | `/canopy` |
| System | DNS providers | `/dns-providers` |
| System | Image registries | `/registries` |
| System | Infrastructure | `/infrastructure` |
| System | Metrics | `/host` |
| System | TLS settings | `/tls-settings` |
| System | About | `/about` |

Each of these pages MUST be headed by the name the sidebar gives it.
The sidebar MUST mark the page the operator is on and the section that page is in.
A view reached from a page, such as an app's detail view from Apps, MUST count as that page and its section.

The section the operator is in MUST be open, showing its pages, when the operator arrives in it.
The operator MUST be able to open and close any section, the one they are in included.

The sidebar MUST show the number of active [faults](../overview.md#fault) beside Faults and the number of [held volumes](../runtime/actuation.md#held-volume) beside Volumes, each only where there are any.
While a section is closed, the sidebar MUST show its pages' counts beside the section's name.
While the console cannot read a count, the sidebar MUST say that counts are unavailable, and MUST NOT show the count as absent.

The sidebar MUST show the host's name, the number of open [web sessions](serving.md#web-session) leading to the [Auth page](#auth), and the [safety mode](#safety-mode) with the control that changes it.
While the console has lost its web session and is opening another, the sidebar MUST say that it is reconnecting.

On a screen too narrow for the sidebar and a page side by side, the console MUST hide the sidebar behind a control that opens it over the page, and MUST close it when the operator chooses a page.
While the sidebar is hidden, the console MUST still show the number of active faults, where there are any, and the safety mode.

## Metric graphs

The console MUST draw each graph from [range queries](../interface/metrics.md#range-queries), so that it shows the figures the CLI shows.
A graph MUST show a gauge in its unit and a counter as a rate per second.
A graph MUST show the band between each point's minimum and maximum behind its average.
A graph MUST show an interval with no point as a gap, and MUST NOT join the points either side of it.
A graph MUST NOT place metrics of different units on one axis.
The graphs of a page MUST share one time range, and pointing at a time on one graph MUST mark that time on every graph of the page.

## Signing in

The console MUST ask the operator for a password when the web interface [asks for one](serving.md#authentication).
When the web interface answers that no credential would authenticate, the console MUST show that sign-in is unavailable, and MUST NOT ask for a password.

## Guarded controls

A console MUST start in the `read` safety mode.
A console reloaded in the same browser tab MAY resume an elevation that has not expired.

A control that changes host state MUST require at least the `write` mode.
A control that removes, revokes, stops, cancels or clears something MUST require the `dangerous` mode, with three exceptions.
A control that clears [faults](../overview.md#fault) MUST require the `write` mode.
A control that takes away an address given for a [host node](#a-host-nodes-addresses) MUST require the `write` mode.
A control that rotates an app's seed MUST require the `dangerous` mode.
Closing a shell the console itself opened, which stops it, MUST be available in every safety mode.
A control that requires a mode above the console's current one MUST be disabled, and SHOULD show the mode it requires.

> [!NOTE]
> Clearing a fault removes only its record, and a fault whose condition still holds is filed again.
> Taking away an address given for a node closes no connection, and the address can be given again.

Elevating to `dangerous` MUST require the operator's confirmation.
An elevation to `write` or `dangerous` MUST revert to `read` no later than ten minutes after it began, and the console SHOULD show the time remaining.
The console reports its safety mode to the web interface as [session tracking](serving.md#session-tracking) specifies.

The console MUST flag its count of [web sessions](serving.md#web-session) and its safety mode control whenever any other web session is in the `write` or `dangerous` mode, whatever the console's own mode.
The flag MUST show, in the colour the console gives that mode, the highest mode any other web session is in.

> [!NOTE]
> The safety mode guards against slips, not against a hostile operator.
> The web interface relays every request whatever mode a console reports.

## Events

### Event feed

The console MUST subscribe to the [event feed](serving.md#event-relay) for as long as its web session is open.
A view the console keeps current from the feed MUST update without polling and without a reload.
On receiving an `EventsDropped` event, the console MUST read afresh every view it keeps current from the feed.

### Events page

The Events page MUST list the host's events, most recent first, each with its time, its type, its app where it names one, a summary of its other members, and the [actor](../interface/wire.md#actor) that caused it where it carries one.
It MUST list both the events recorded in the [event history](../interface/events.md#event-history) and those arriving on the event feed, with no event listed twice.
It MUST let the operator load older events until the history has no more.

The operator MUST be able to narrow the list by kind, app, actor, and text the event contains, in any combination.
A filter MUST apply to the whole of the event history and to events as they arrive.
The apps and actors offered MUST be those the event history [holds](../interface/events.md#event-filters), whether or not the app is still registered.

| kind | events |
| --- | --- |
| Apps | [app events](../interface/events.md#app-events) |
| Operations | [operation events](../interface/events.md#operation-events) |
| Faults | `FaultFiled` and `FaultCleared` |
| Resources | `ResourceStateChanged` and `InstanceHealthChanged` |
| Site | [site resource events](../interface/events.md#site-resource-events) |
| Postgres | [Postgres events](../interface/events.md#postgres-events) |
| Mesh | [mesh events](../interface/events.md#mesh-events) |
| Sessions | [session events](../interface/events.md#session-events) and the web interface's [web session events](serving.md#session-tracking) |
| System | [server events](../interface/events.md#server-events) |

Every kind except Sessions MUST be shown when the page loads.
The list MUST mark each place where events are missing, as an `EventsDropped` event reports them.

> [!NOTE]
> The web interface originates web session events itself, so they are listed as they arrive and are not in the event history.
> They are frequent enough to bury everything else, which is why the page opens without them.

## Faults

The Faults page MUST list every active [fault](../overview.md#fault) on the host, each with its app, kind, description and when it was filed, and MUST keep the list current without a reload.
For a fault whose description names something with logs, the page MUST lead to those logs.

## Infrastructure

The Infrastructure page MUST show each component of the [infrastructure status](../interface/status.md#infrastructure-status) with its state, its software and version, its image, and for each of its instances, the instance's name and when it started.
Where an instance runs another version or image than its component's, the page MUST show the instance's own.
While a component has more than one instance, the page MUST list each apart, and MUST show which one is serving.
The page MUST distinguish what the server could not determine from a component that is stopped.
Where the running [mesh process](../mesh/overview.md#mesh-process) is of another version than the one installed, or uses [libraries replaced since it started](../interface/status.md#infrastructure-status), the page MUST name that version or those libraries.
In either case the page MUST offer to [replace it](../interface/mesh.md#replacing-the-mesh-process), in the `dangerous` [safety mode](#guarded-controls), and MUST ask the operator to confirm, stating that the connections passing through it can drop.
It MUST lead to each component's [logs](../interface/logs.md).
It SHOULD refresh what it shows periodically while it is open.

> [!NOTE]
> A component has two instances while a [proxy upgrade](../runtime/proxy.md#proxy-upgrades) is under way.

The page MUST graph the [Seedling metrics](../runtime/metrics.md#seedling-metrics) of the proxy and the resolver, as [graphs](#metric-graphs) specifies.

## Definition forms

Wherever the console takes a definition, in registering an app, updating an app's definition, creating a template or updating a template's definition, it MUST let the operator give it in any of these forms.

| form | what the operator gives | taken as |
| --- | --- | --- |
| editor | the bundle's files, written in the [bundle editor](#bundle-editor) | `bundle` |
| archive | a file in the form [definition packing](../interface/client.md#definition-packing) writes | the `bundle` the web interface's [definition archives](serving.md#definition-archives) method returns for it |
| GitHub folder | a URL of the form `https://github.com/<owner>/<repo>/tree/<ref>/<folder>` | the `bundle` and `origin` the web interface's [GitHub folders](serving.md#github-folders) method returns for it |
| reference | an OCI reference | `reference` |

An update of an app's or a template's definition MUST open on the form its current definition came from: reference for a fetched definition, GitHub folder with the reported origin's URL filled in for a pushed definition whose reported origin is a GitHub folder URL, and editor otherwise.

For a GitHub folder, the console MUST apply the same files it previewed, without downloading the folder again in between.
Before it applies a definition from a GitHub folder, the console MUST show the operator the URL and the commit the folder resolved to.
Before it applies a definition from a reference, it MUST show the operator the reference.
The console MUST NOT send a definition from an archive the web interface refuses, and MUST show the operator why.

## Bundle editor

The bundle editor MUST list a bundle's files by their [bundle paths](../language/bundle.md#bundle-paths), and let the operator open any file and edit its contents.
It MUST let the operator add a file, empty or with the contents of a file from the operator's computer, rename a file, and delete a file.
It MUST NOT let the operator give a file a bundle path that is invalid or names the bundle root, or that, once normalised, another file already has, lies beneath another file, or has another file beneath it.
A file that is not valid UTF-8 MUST be listed, MUST NOT be editable, and MUST be sent unchanged unless the operator renames or deletes it.

For a new app or template, the editor MUST start with a bundle holding an empty `app.seed.rhai` and nothing else.
For an app or template that already has a definition, the editor MUST start with that definition's files.
The console MUST NOT apply an edit to an existing definition until it has read the definition's files, and MUST show the reason when it cannot read them.

The console MUST send the editor's files as `bundle`, without `origin`, so the definition is recorded as pushed.

> [!NOTE]
> A bundle holding only `app.seed.rhai` has the same content hash as the same text sent as a script, so a one-file definition reads the same whichever way it was supplied.

## App definitions

The app detail view MUST show the source of the app's current definition, from its [definition provenance](../interface/definitions.md#provenance-reporting).
For a fetched definition, it MUST show the reference and digest.
For a pushed definition, it MUST show the content hash and the actor who pushed it, with any origin the client reported, marked as reported by the client.
Where the definition's [metadata table](../language/bundle.md#metadata-table) holds any keys, the view MUST show each top-level key with its value, showing an array or a table as JSON.

The console MUST let the operator update an app's definition in any of the [definition forms](#definition-forms).
For an app whose definition was fetched, it MUST offer the [tags](../interface/definitions.md#repository-tags) of the recorded reference's repository to pick from, and the operator MAY instead enter a complete reference.
The operator MAY change parameters alongside the new definition.
Before the update is applied, the console MUST show the [planned change](../interface/params.md#change-planning), including any validator rejections, and MUST NOT apply a change that is rejected.
The console MUST issue the update as a single [`/apps/update`](../interface/apps.md#update) request.
While the app has an active `definition_source_moved` fault, the console MUST show beside the provenance that the recorded tag has moved, and offer that tag to update to.


## App status

The apps list MUST show, for each app with active faults, how many there are, beside the app's status and in the colour the console uses for faults.
It MUST NOT show a fault count for an app with none.

For an app whose status is `awaiting_params`, the app detail view MUST name the parameter the app [awaits](../language/parameter.md#awaiting-a-parameter) and offer to set it.

The app detail view MUST show the app's [Canopy application type](../language/app.md#canopy-type) when its definition declares one, and beside each resource that [declares a type](../language/app.md#resource-canopy-types) of another application, that type.

The apps list MUST show, beneath each app relying on Canopy, the types of the app's [Canopy applications](../runtime/canopy-reporting.md#canopy-applications-of-an-app), the app's own type first, each in the colour the console uses for its [application status](../runtime/canopy-reporting.md#application-health).
Each type MUST lead to the app detail view filtered to that application.

The app detail view MUST let the operator filter it to one of the app's Canopy applications, showing only that application's resources and reported checks, and MUST let the operator clear the filter.

The app detail view MUST show the app's [reported checks](../interface/apps.md#reported-checks), grouped by Canopy application, with each check's source, name, result, reporting pod and when it was reported, marking each whose report has expired.
It MUST mark each declared reporting pod whose report the runtime does not hold.

For each Deployment with a declared [healthcheck](../language/deployment.md#health-checks), the app detail view MUST show, beside the Deployment's lifecycle state, that it declares one, its `on_failure` response, and its current check state: passing, failing, or within its start period.
The console MUST show a passing check in its success colour, a failing check in its error colour, and a check within its start period in its warning or neutral colour.
On hover or focus, the console MUST reveal the healthcheck's `kind`, its `on_failure` response and, for a command healthcheck, a truncated form of its command.

## Priority

The app detail view MUST show the app's [priority](../interface/app-control.md#app-priority) and let the operator set it to any level the Operator Interface accepts.
The apps list MUST mark each app whose priority is not `normal`, beside its status, and MUST NOT mark an app at `normal`.
The mark MUST distinguish a raised priority from a lowered one by colour, following the status colours the console uses elsewhere.
A change of priority MUST appear in both views without a reload.

For each Deployment declaring a [priority](../language/deployment.md#priority) other than `normal`, the app detail view MUST show the declared level beside the Deployment's lifecycle state, as configuration, not as a control.
That indicator MUST use the same colours as the app priority mark, so that a level reads alike in both.
That indicator MUST read as standing within the app, not across apps.

> [!NOTE]
> [Kill order](../runtime/priority.md#kill-order) is app-major, so a `Critical` Deployment in a `low`-priority app is shed before any workload of a `high`-priority app.

## Shells

The console MUST offer each shell an app defines, as an action of kind `shell` in its [description](../interface/apps.md#description), and MUST collect values for the shell's declared parameters before opening it.
It MUST offer a [volume shell](../interface/shells.md#volume-shells) over a single volume from each site volume and each app volume resource it lists, and MUST open it without asking the operator for anything further.
The console MUST label a volume shell with the volume's [display name](../interface/shells.md#volume-shells).

The console MUST show open shells in a persistent sidebar of their own, between the [navigation](#navigation) and the page, one tab per shell, and MUST let several shells be open at once.
It MUST fit each terminal to the space it has and send [`/shells/resize`](../interface/shells.md#resizing-a-terminal) when that space changes, with at most one resize request in flight for a shell at a time.
When a shell exits, the console MUST show its exit code and offer to close or reopen it.
When the operator closes a shell that has not exited, the console MUST stop it with [`/shells/stop`](../interface/shells.md#stopping-a-session).

Volume shells MUST be available in every safety mode.
In the `read` mode the console MUST open a volume shell with `read_only: true`, and MUST mark its label as read-only.
In the `write` and `dangerous` modes the console MUST open a volume shell read-write.
The safety mode in force when the operator opens a shell MUST govern its mounts for the shell's lifetime.

## Images

The Images page MUST show every image in the host's local storage, with its references, size, last use, and whether it is pinned or in use, and let the operator remove it.
It MUST show the host's image pins, with the pinning app, reference and time pinned, and let the operator clear each.
It MUST let the operator remove every image that is not backing a running container in one action.

The app detail view MUST show the images the app's running containers use and the images the app has pinned, let the operator remove each, and clear all of the app's pins in one action.
It MUST offer to [discover](../interface/images.md#image-discovery) the app's images from its handlers in lenient mode, and show each discovered reference as potentially used, distinct from in use and pinned.
When a handler's probe reports an error or is skipped, the console MUST show it beside the results.
The console MUST let the operator pull and pin, for the app, every discovered reference not already present or pinned.

Before removing an image, the console MUST ask the operator to confirm, stating that removal fails while the image is in use.
The console MUST NOT offer to force an image's removal, nor to pull a reference the operator supplies.

## Volumes

Before the console deletes a volume or confirms the deletion of a held volume, it MUST ask the operator to confirm, stating the consequence for that kind of volume:

| action | consequence |
| --- | --- |
| confirming deletion of a held volume | its data is removed permanently |
| deleting a managed site volume | its data is held, awaiting the operator's confirmation |
| deleting a snapshot site volume | the snapshot's data is removed permanently, and its source volume is untouched |
| deleting a bind site volume | only the reference is dropped, and the host path is untouched |

The console MUST keep the number of held volumes in its [navigation](#navigation) current without a reload.

## Restart history

The Restarts page MUST list [restart records](../interface/faults.md#restart-records), most recent first, with their app, instance, time and exit status, and let the operator filter them by app.
It MUST distinguish deliberate restarts from recovery restarts.
It MUST show the crash-loop rate threshold and window, and let the operator change them.

## Certificates

The TLS certificates page MUST let the operator list per-hostname certificate policies, clear one, and add one binding a hostname or wildcard either to ACME DNS-01 through a configured DNS provider or to the Canopy-only policy.
For each hostname, it MUST show the strategy responsible for it and when that strategy falls through to the next, as [hostname listing](../interface/tls.md#hostname-view) reports, with Canopy certificates among the others.

The page MUST group stored certificates by label and show each one's state, origin, issuer, expiry and serial.
It MUST flag a self-signed certificate, and one that expires within fourteen days.
For a certificate obtained through a certificate signing request, the console MUST show the hostnames requested where they differ from the certificate's primary subject alternative name, and MUST flag the certificate, naming the missed hostnames, when it does not cover them all.

A certificate signing request the console begins MUST take one or more hostnames, each a hostname or a `*.<suffix>` wildcard, as [beginning a request](../interface/tls.md#certificate-signing-requests) accepts.
For an active manual or request-derived certificate that expires within fourteen days or has expired, the console MUST offer to [renew](../runtime/tls/certificates.md#certificate-signing-requests) it.
To renew, the console MUST begin a certificate signing request pre-filled, editably, with the certificate's DNS subject alternative names and the hostnames it currently serves.
Where the certificate already has a pending renewal, the console MUST lead to that renewal instead, and MUST name the certificate a pending renewal renews.

The TLS settings page MUST let the operator view and edit the ACME contact email and the certificate profile used for issuance.

The DNS providers page MUST let the operator list DNS providers without their credentials, add a Route 53 provider, and delete a provider.
When adding a provider also creates a [`*` policy](../runtime/tls/certificates.md#policies), the page MUST say so, and lead to the TLS certificates page.

> [!NOTE]
> The TLS secrets the Operator Interface withholds, and the console therefore never receives, are set by [TLSM](../interface/tls.md#conventions).

## Canopy

The Canopy page MUST show whether the host is [enrolled](../runtime/canopy.md#enrolled), not enrolled, or holds a registration the runtime [cannot read](../runtime/canopy.md#unreadable-registration), and while it is enrolled, the server identifier, the API address, when it was enrolled, and when Canopy was last contacted.
It MUST show the outcome and time of the most recent Seedling report, the most recent host report and the most recent source report of each source, each with its error when it failed, and each Canopy application of each app relying on Canopy, with its app and type.

The console MUST let the operator [enrol](../interface/canopy.md#enrolling) the host with a ticket and passphrase, and [import](../interface/canopy.md#importing) a registration with an export and passphrase, whether or not the host is enrolled.
It MUST take each passphrase in a field that does not show what is typed.
Enrolling and importing MUST require the `write` [safety mode](#guarded-controls) while the host is not enrolled.
While it is enrolled, they MUST require the `dangerous` mode, and the console MUST first ask the operator to confirm, naming the server identifier the new registration replaces, and, while the host has [accepted names](../runtime/canopy-dns.md#accepted-name), saying that they stay published in Canopy and that this host will neither refresh nor withdraw them.
While the registration cannot be read, they MUST require the `dangerous` mode, and the console MUST first ask the operator to confirm, saying that the registration the host holds will be replaced.

While the host is enrolled, or the registration cannot be read, the console MUST let the operator [unenrol](../interface/canopy.md#unenrolling) it, in the `dangerous` mode, and MUST first ask the operator to confirm, saying that each app relying on Canopy will be faulted and that no certificate will be obtained or renewed through Canopy until the host is enrolled again, and, while the host has accepted names, that they stay published in Canopy and that this host will neither refresh nor withdraw them.
While the host is enrolled, it MUST let the operator [export](../interface/canopy.md#exporting) the registration, in the `dangerous` mode, and MUST show the passphrase and the export apart, each with a control to copy it.
The console MUST show an export's passphrase only until the operator leaves the view.

> [!NOTE]
> An export changes nothing on the host, but it hands out the key material Canopy authenticates the host by, so it is guarded as a destructive control is.

### Canopy DNS names

The Canopy page MUST show the [DNS status](../interface/canopy.md#dns-status): whether DNS publishing is on, the DNS addresses with each mismatched one marked, and each hostname with its state, its apps, the addresses Canopy accepted for it, and the reason of its latest request where it has one.
It MUST show the DNS status whether or not the host is enrolled, MUST say that nothing is registered while the host is not enrolled, and MUST say that DNS requests are held while the runtime [cannot read the registration](../runtime/canopy.md#unreadable-registration).

The console MUST let the operator edit the DNS addresses and save them, in the `write` safety mode while DNS publishing is off, and while it is on in the `dangerous` mode, after asking the operator to confirm, saying that the host's [accepted names](../runtime/canopy-dns.md#accepted-name) will move to the new addresses.
Beside the addresses it MUST offer the [suggested](../interface/canopy.md#dns-address-suggestions) public addresses and local addresses, each as a control that fills the addresses being edited with that suggestion, which the operator then saves or discards.
The console MUST offer one control for DNS publishing, labelled with the change it makes, which turns publishing on, in the `write` mode, or off, in the `dangerous` mode after asking the operator to confirm.
The confirmation MUST say that the host's [accepted names](../runtime/canopy-dns.md#accepted-name) will be withdrawn from Canopy, which will stop publishing them, and that they will no longer resolve in public DNS unless something other than Canopy publishes them.
It MUST name the first five accepted names in hostname order, and how many others there are, or say that no name is accepted when there is none.
For a hostname waiting after a refusal, the console MUST offer a control, in the `write` mode, that [retries](../interface/canopy.md#retrying-a-dns-name) it.
The console MUST keep the DNS status current from `CanopyDnsChanged` events, and SHOULD refresh the hostnames' states periodically while the view is open.

## Mesh

The Mesh page MUST show the host's own [node](../mesh/overview.md#node): its description, its [mesh name](../mesh/addresses.md#mesh-names), its [node type](../mesh/overview.md#node-type), and each other [identity](../mesh/identity.md#several-identities) the host holds, with which is primary.
It MUST show whether the host [relays](../mesh/relaying.md#relaying) and the rate at which it is relaying, against its limit where it has one and alone where it has none, and MUST list the [pairs of nodes it is relaying for](../mesh/relaying.md#relay-activity) while there are any, keeping both current while the page is open.
It MUST list every other node the host knows of in its mesh, host nodes apart from device nodes, each with its description, mesh name, node type, whether it is reached directly, through which relays, or not at all, and which node admitted it.
It MUST show a node that has [no connection open](../mesh/connections.md#open-connections) because none is in use with when it was last connected, and MUST NOT show it as out of reach.
It MUST list each [unread node](../mesh/trust.md#unread-node) apart from the others, as one that the host can use only once it is upgraded.
It MUST mark each node that the host takes to run a [version that does not work with its own](../mesh/wire.md#versions-that-do-not-work-together), and MUST NOT show such a node or an unread one as out of reach.
It MUST list [dormant](../mesh/trust.md#dormant-node) nodes apart from the others, each with when it was last heard from and, for a device node, when it [stops being trusted](../mesh/trust.md#devices-not-heard-from-for-a-year).
While a former stealth secret is still accepted, it MUST say so, with the nodes not known to hold the current one.
It MUST mark each node that was admitted by a [revoked](../mesh/trust.md#revoking-a-signer) signer.
It MUST mark each host node that has addresses the host [leaves out](../interface/mesh.md#listing-nodes), naming the [network](../mesh/process.md#excluded-interfaces) that they lead over.
The mark MUST lead to [setting the node's addresses](#a-host-nodes-addresses).
It MUST show the [environment](../mesh/joining.md#canopy-nodes) the mesh is of, by the description of its Canopy node, where it has one.
It MUST list the services the host exposes, each with its name, port, protocol, target, who can use it and whether its traffic is [compressed](../mesh/services.md#compression), marking one whose [target is missing](../mesh/services.md#exposed-services), and the [invites](../mesh/joining.md#invites) the host has issued that are neither used nor expired.
Wherever the console shows a [long list](../interface/mesh.md#long-lists) of the mesh, it MUST end it with how many more entries there are, where the server left any out.
A table of such a list MAY begin with only the first of its entries, and MUST then say how many more there are and offer to show them.
A sentence MAY name only the first nodes of such a list, and MUST then say how many more there are.
While the host is in a [mesh of one](../mesh/joining.md#mesh-of-one), the page MUST offer issuing an invite and joining with a ticket in place of the lists of nodes.
While the runtime cannot reach the [mesh process](../mesh/overview.md#mesh-process-lifetime), or the mesh process cannot read an [identity key](../mesh/identity.md#identity-keys) or the membership statements and stealth secrets kept beside it, the page MUST say so, with the reason, in place of everything else.
It MUST do the same while the mesh state is [unusable](../mesh/process.md#mesh-state-migrations), and MUST NOT offer to discard the identity then.
While the runtime can reach the mesh process, the page MUST lead to the [connection log](#connection-log) all the same.

The console MUST let the operator:

| action | [safety mode](#guarded-controls) |
| --- | --- |
| issue a ticket or an [invite link](../mesh/joining.md#invite-links), choosing the node type it admits | `write` |
| redeem a ticket | `write` |
| set the host's description, the DNS names it [announces](../mesh/connections.md#finding-peers) and how fast it relays, and turn its relaying and each [built-in service](../mesh/services.md#built-in-services) on | `write` |
| set the [addresses given for a host node](#a-host-nodes-addresses) | `write` |
| expose a service, let more nodes use one, and change its tags, its target or its compression | `write` |
| turn relaying or a built-in service off, or let fewer nodes use a service | `dangerous` |
| add an identity, and make one primary | `write` |
| [rotate](../mesh/connections.md#rotation) the stealth secret | `write` |
| end a former stealth secret | `dangerous` |
| cancel an invite, or stop exposing a service | `dangerous` |
| [remove](../mesh/trust.md#removing-a-node) a node | `dangerous` |
| confirm or dismiss another host's [removal of a host node](../mesh/trust.md#removing-a-host-node) | `dangerous` |
| [leave](../mesh/joining.md#leaving) the mesh, or give an identity up | `dangerous` |
| [discard an identity](../mesh/identity.md#identity-keys) that cannot be read | `dangerous` |

As the operator exposes a service, the console MUST offer the host's site services and exported app services as targets, and MUST have the operator choose who can use it, starting with no node chosen.
The console MUST show the choice of compression as the operator exposes a TCP service, with compression already chosen.
Before it stops exposing a service, or takes one away from a node, the console MUST ask the operator to confirm, stating that open connections close at once.
As the operator issues a ticket, the console MUST show the addresses it will carry and let the operator add more, and MUST let them choose [how long it lasts](../mesh/joining.md#invites).
Before it discards an identity that cannot be read, the console MUST ask the operator to confirm, saying that the host begins a new mesh of one as a new node.
The console MUST NOT offer an action that the host's [node type](../mesh/overview.md#node-types) does not allow.
The console MUST show a ticket, invite link or PIN it has issued, with a control to copy it, only until the operator closes it.
The console MUST let the operator show an invite link as a QR code in place of its text, with the PIN beside it, for a person to scan from the screen.
It MUST show each removal [awaiting an operator](../mesh/trust.md#removing-a-host-node) above everything else on the page, with who signed it and what confirming does.
Where redeeming a ticket brings in [hosts the operator is asked about](../mesh/joining.md#joining-two-hosts), it MUST list those hosts, with how many devices the other mesh has, and ask the operator to confirm.

Before the console removes a node, it MUST ask the operator to confirm, stating the consequence:

| node | consequence |
| --- | --- |
| a device node | it is cut off from the whole mesh, and needs a new invite to come back |
| a host node | this server cuts it off at once, each other server does once its own operator confirms, and it needs a new invite to come back |
| a node whose type the host does not know | this server cuts it off at once, another server may wait for its own operator to confirm, and it needs a new invite to come back |
| any node, where this server is a host member | this server cuts it off, and no other node does |

Where the node is a signer, the console MUST have the operator choose whether it is [retired or revoked](../mesh/trust.md#retired-and-revoked-signers), and MUST NOT choose for them.
It MUST offer the two as "Replaced or returned" and "Lost or stolen", each with what becomes of the nodes the signer let in.
The Mesh page MUST name what happens to a node or a person, and SHOULD NOT rely on the operator knowing the terms of the [mesh trust rules](../mesh/trust.md).
Where the host does not know the node's type, the console MUST offer the same choice and MUST NOT require one.
Where the node is an [unread node](../mesh/trust.md#unread-node) that is not known to be a [member](../mesh/overview.md#signer-and-member), the console MUST say, unless the operator has chosen that it is retired, that removing it here does [not settle what it let in and removed](../mesh/trust.md#retired-and-revoked-signers), and that a server running a newer version can settle it.
Before a signer is removed, the console MUST list each [unread node that would stop being one](../mesh/trust.md#retired-and-revoked-signers), saying what it takes for the node to stay.
Where it is revoked, the console MUST list [the nodes it let in and the removals the operator can undo](../mesh/trust.md#revoking-a-signer), and MUST let the operator keep or undo each, all at once or one by one.
Where such a list [leaves nodes out](../interface/mesh.md#long-lists), the console MUST say what becomes of them, and MUST NOT offer the nodes it does list as all of them.

### A host node's addresses

The console MUST let the operator set the [addresses given](../interface/mesh.md#setting-a-peers-addresses) for every host node that the Mesh page lists, those that are [dormant](../mesh/trust.md#dormant-node) included.
It MUST show the addresses and DNS names given for the node, and MUST let the operator add one and take any of them away.
It MUST say that the host tries the addresses given whatever route they take.
Where the node has addresses that the host [leaves out](../interface/mesh.md#listing-nodes), the console MUST show those under the network that they lead over.
It MUST let the operator add one that leads over Tailscale by choosing it, and MUST NOT offer one that leads to the host's own containers.
It MUST show an address or name that the server refuses as refused, with the reason, and MUST keep what the operator has entered.
It MUST take an address or a DNS name, with or without a port, in one control, as it does for the addresses added to a ticket.

> [!NOTE]
> A server that moved while it was out of reach is a main reason to give an address, and by then it can be dormant.
>
> An address that leads to the host's own containers would reach one of those and never the node, so the node needs another address.

### Connection log

The Mesh page MUST lead to a view of the host's [connection log](../mesh/services.md#connection-log), at the path `/mesh/connections`, that lists each connection with its direction, node, service, when it opened and closed, and the bytes carried each way.
It MUST show each connection still open as open, each that was lost as lost, and each refused as refused, with the reason and how many times.
It MUST let the operator search the log by node, service and time, and [export](../interface/mesh.md#connection-log-export) everything the search finds.
While the log cannot be read, the view MUST say so in place of the list.

### Finding services

While the host is not in a [mesh of one](../mesh/joining.md#mesh-of-one), the Mesh page MUST lead to a view, at the path `/mesh/services`, that [finds services](../interface/mesh.md#finding-services) across the mesh.
The view MUST list each service found with its node, name, port, protocol and tags.
It MUST begin with every service that the host nodes offer this host, and MUST let the operator narrow the list by name, tags and protocol, and include device nodes.
It MUST show above the list, for as long as there are any, the nodes that could not be asked, marking those that are [dormant](../mesh/trust.md#dormant-node).
It MAY show how many there are in place of their names, and MUST then let the operator open a list of them, each with its mesh name.
Where nothing is found and some nodes could not be asked, the view MUST NOT say that no node has such a service.

### Links to a peer's service

Where the operator adds an endpoint to a site service, the console MUST let them choose a host node of the mesh in place of giving a remote host.
It MUST then offer the services that node [offers](../interface/mesh.md#services-a-peer-offers) this host, and fill in the endpoint from the one chosen.
Where the node does not answer, the console MUST say so, and MUST let the operator give the service's port and protocol themselves.
The Services page MUST show a link by its node's description and mesh name.

## Backups

The Backups page MUST show each [own backup type](../runtime/backups.md#own-backup-type) with what the [backup status](../interface/backups.md#status) reports of it: the latest run with when it ended, its outcome, and its snapshot identifier or its error; the run in progress with what it has uploaded against what it expects; when a back-off in force ends; and for `seedling-config`, whether a configuration change is waiting for a run.
It MUST follow runs starting and ending without the operator reloading the view.
When the oldest staged journal entry of `seedling-logs` is a day old or more, the view MUST mark the type with how many whole days old it is, as "1 day out of date" or "N days out of date", and MUST show nothing of staging otherwise.

While the host is enrolled, the console MUST let the operator [back up](../interface/backups.md#running-a-backup) each type now, in the `write` [safety mode](#guarded-controls), unless a run of that type is in progress.
While the host is not enrolled, the view MUST say so and link to the [Canopy page](#canopy).

## Postgres

The Postgres page MUST list each [Postgres cluster](../overview.md#postgres-cluster) with what [`/postgres/clusters/list`](../interface/postgres.md#listing-clusters) reports of it: its name, major version and running version, its state, its budget weight, its connection capacity, count and minimum, its last backup, and, where they apply, that it is behind the host catalog and what awaits a restart.
It MUST show the host's [Postgres budget](../interface/postgres.md#reading-the-budget), and whether an operator has set it.
Under each cluster it MUST list the Postgres databases mapped to it, each with its app, its recorded database name and whether it is ready, with the reason where it is not, and the cluster's held databases.
It MUST list apart the Postgres databases that are not mapped.

The console MUST let the operator create, update, back up, restart, upgrade and delete clusters, set and clear the host's Postgres budget, set and remove a cluster's setting overrides, add and remove host catalog entries, map, remap and unmap Postgres databases, and drop held databases.
Creating and updating a cluster, backing one up, setting or clearing the Postgres budget, setting an override, adding a catalog entry and mapping a Postgres database MUST require the `write` [safety mode](#guarded-controls); restarting, upgrading and deleting a cluster, removing an override or a catalog entry, remapping and unmapping a Postgres database and dropping a held database MUST require the `dangerous` mode.
It MUST let the operator open a [database shell](../interface/shells.md#database-shells) on a cluster, as for an app's [shells](#shells), requiring the `dangerous` mode for a `psql` session as a superuser and the `write` mode for any other.

While a cluster is not running and Postgres databases are mapped to it, the console MUST let the operator delete it with its mappings.

Before the console restarts, upgrades or deletes a cluster, unmaps or remaps a Postgres database, or drops a held database, it MUST ask the operator to confirm, stating the consequence:

| action | consequence |
| --- | --- |
| restarting a cluster | every app with a database on the cluster loses its connections while it restarts |
| deleting a cluster | the cluster stops, and its data is held, awaiting the operator's confirmation |
| deleting a cluster with its mappings | its data is held, and its Postgres databases are unmapped without being held, so their apps' workloads using them cannot start |
| upgrading a cluster | every workload using a database on the cluster stops until the upgrade ends |
| unmapping a Postgres database | its database is held on the cluster, and its app's workloads using it cannot start |
| remapping a Postgres database | its database on the previous cluster is held, and its app uses the one placed on the target |
| dropping a held database | its data is removed permanently |

Where the cluster has [held databases](../runtime/postgres/databases.md#held-databases), the confirmation of its deletion MUST also state how many, and that they can no longer be restored one by one.

## Auth

The Auth page MUST list the authorised client keys, and let the operator authorise a key and revoke a key.
It MUST also show the host's [connected clients](#connected-clients).

### Connected clients

The Auth page MUST show the open web sessions, shell sessions and port forwards, and the recently active actors, that [`/connected-clients/list`](serving.md#connected-clients) reports.
Each entry MUST show its actor and when it connected or opened, with the app for a shell or forward.
A web session entry MUST also show its `last_seen` and its safety mode.
The console MUST keep the number of open web sessions in its [navigation](#navigation) current without a reload.
The console MUST keep the page current from the `WebSessionStarted`, `WebSessionStopped`, `WebSessionModeChanged`, `ShellStarted`, `ShellExited`, `ForwardStarted` and `ForwardStopped` events, without polling.

## About

The About page MUST show the version of the web interface that serves the console, a link to Seedling's [source](../licensing.md#seedlings-licence), and a link to BES International at `https://www.bes.au`.
It MUST show the [licence notice](../licensing.md#licence-notice), and let the operator open the full text of Seedling's licence.
It MUST list the [infrastructure software](../licensing.md#infrastructure-software-credits), with the name, version and licence of each and a link to its address, and MUST say where a version varies between hosts.

The page MUST list every package of the [package listing](../licensing.md#package-listing), with its name, version and licence, in name order.
It MUST let the operator open any package's licence texts and follow a link to its address.
It MUST let the operator filter the packages by name or licence, and MUST show how many match.

> [!NOTE]
> The [Metrics page](#operator-capabilities) shows the version of the daemon, which can differ from that of the web interface.
