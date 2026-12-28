---
id: SITE
---

# Site resources

Applies to the volumes, services and ingresses that [operators](../overview.md#operator) manage on a [host](../overview.md#host) independently of any [app](../overview.md#app), and to the mappings that bind an app's external volumes and services to them.

## Borrowed terms

| term | meaning |
| --- | --- |
| A record | a DNS resource record carrying an IPv4 address, as defined by [RFC 1035](https://www.rfc-editor.org/rfc/rfc1035) |
| AAAA record | a DNS resource record carrying an IPv6 address, as defined by [RFC 3596](https://www.rfc-editor.org/rfc/rfc3596) |
| NAT64 | translation from IPv6 clients to IPv4 servers, as defined by [RFC 6146](https://www.rfc-editor.org/rfc/rfc6146) |
| Well-Known Prefix | the IPv6 prefix `64:ff9b::/96` for IPv4-embedded addresses, as defined by [RFC 6052](https://www.rfc-editor.org/rfc/rfc6052) |
| redirect | an HTTP response with a 3xx status code, as defined by [RFC 9110 §15.4](https://www.rfc-editor.org/rfc/rfc9110#section-15.4) |
| ACME | the Automatic Certificate Management Environment protocol, as defined by [RFC 8555](https://www.rfc-editor.org/rfc/rfc8555) |

## Terminology

### Site volume

A named volume an operator manages on a host, which apps can use through their external volumes.

### Site service

A named service an operator manages on a host, which forwards to addresses outside the host's apps.

### Site ingress

A named hostname an operator or a discovery provider manages on a host, through which traffic can reach an app's services.

### Attachment

The binding of one port and protocol on a site ingress to a target.

### Discovery provider

A part of the runtime that creates and maintains site ingresses from the host's own configuration.

## Site volumes

A site volume is one of three kinds:

| kind | storage |
| --- | --- |
| managed | a directory the runtime creates and maintains in the [data directory](actuation.md#data-directory), as a [snapshottable volume](actuation.md#volume-storage) where the data directory is on the host's snapshotting volume store |
| bind | a host path the operator supplies, mounted as it is |
| snapshot | a read-only snapshot of another volume, created by the runtime |

A site volume is mapped read-write or read-only.
The runtime MUST mount a snapshot site volume read-only, whatever its mapping says.

The runtime MUST create and delete site volumes only on operator commands.
The runtime MUST create a managed site volume's storage when the volume is created.
The runtime MUST refuse to create a bind site volume whose host path is on a filesystem that cannot be [mounted through an ID mapping](actuation.md#volume-mounts), and MUST refuse one where it cannot establish whether it can.

> [!NOTE]
> What is mounted at a host path can change after the volume is created, so an instance mounting it is still held off as [volume mounts](actuation.md#volume-mounts) set out.

When an operator deletes a managed site volume, the runtime MUST [hold](actuation.md#held-volumes) its data.
When an operator deletes a snapshot site volume, the runtime MUST delete its storage.
When an operator deletes a bind site volume, the runtime MUST forget the volume and MUST leave the host path untouched.
The runtime MUST reject the deletion of a site volume while an external volume mapping targets it.

The runtime MUST emit an [event](../interface/events.md) and record an [audit log](audit-log.md#entries) entry when an operator creates or deletes a site volume.
A deletion event MUST identify the site volume's kind, and the held volume created when the deletion held the volume's data.
A snapshot, a promotion and a [restore](actuation.md#held-volumes) each bring a site volume into being with an event of their own, and the runtime MUST NOT emit a creation event for them as well.

### Site volume names

The runtime MUST reject, as an invalid request, every operation that would bring a new site volume into being under a name that is taken.
These operations are creating a site volume, snapshotting to one, promoting a snapshot into one, and [restoring a held volume](actuation.md#held-volumes) as one.
The runtime MUST reject the operation before it touches any storage.

A name is taken when a site volume is recorded under it, or when storage exists at the name without a record.
Checking that a name is free and taking it MUST be one indivisible step, so that of two concurrent operations naming the same site volume, exactly one proceeds and the other is rejected.

> [!NOTE]
> Storage operations do not refuse a name in use on their own terms: a snapshot taken onto an existing directory is placed inside it, leaving a subvolume nested in an unrelated volume with no record pointing at it.
> Unrecorded storage is refused rather than taken over because leftovers cannot be told from an operator's volume whose record is not yet written.

### Site volume snapshots

An operator MAY snapshot an app volume or a managed site volume into a new snapshot site volume, when that volume is stored as a [snapshottable volume](actuation.md#volume-storage).
A snapshot site volume MUST record the volume it was taken from.
The runtime MUST reject a request to snapshot a volume that is not stored as a snapshottable volume.

The runtime MUST emit an event when it creates a snapshot site volume, identifying the new snapshot and its source volume, app or site.

### Snapshot promotion

An operator MAY promote a snapshot site volume into a new managed site volume under a name the operator chooses, when the data directory is on the host's snapshotting volume store.
The runtime MUST create the new volume as a writable copy of the snapshot's contents, and record it as a managed site volume.
Promotion MUST leave the snapshot unchanged.
On a host whose data directory is not on the snapshotting volume store, the runtime MUST reject a promotion request.

The runtime MUST emit an event when it promotes a snapshot, identifying the new managed site volume and the source snapshot.

## External mappings

An operator maps an app's external volume to a site volume or an app's exported volume, and an app's external service to a site service or another app's service.

A mapping's target exists while the site volume or site service it names exists, or while the app it names is registered and that app's current definition declares the volume or service it names, exported in the case of a volume.
The runtime MUST keep a mapping whose target stops existing, as when the target's app is deregistered, the target volume or service leaves the target app's definition, or the target volume is no longer exported.
While a mapping's target does not exist, the runtime MUST treat the mapped external volume or external service as unmapped.

After each external volume or external service mapping is created, removed or retargeted, the runtime SHOULD begin a [reconciliation loop](reconciliation.md#reconciliation-loop) iteration without waiting for the next one to fall due.

The runtime MUST emit an event and record an audit log entry when an external volume mapping or an external service mapping is created, removed, or retargeted.
The event MUST identify the app, the external name, and the new target, or that the mapping was removed.
A retargeting event MUST also identify the previous target.

## Site services

A site service has a name, an optional description, and zero or more endpoints.
Each endpoint has these members:

| member | meaning |
| --- | --- |
| `service_port` | the port on which the site service exposes this endpoint |
| `protocol` | `tcp`, `udp` or `http` |
| `remote_host` | the address traffic is forwarded to: an IPv6 literal, an IPv4 literal, a DNS name, or a [mesh name](../mesh/addresses.md#mesh-names) |
| `remote_port` | the port traffic is forwarded to |

The `(service_port, protocol)` pairs across a site service's endpoints are the ports the site service exposes.
The runtime MUST distribute traffic for a site service's `(service_port, protocol)` across the `(remote_host, remote_port)` of every endpoint with that pair, as for any [service with several backends](../language/service.md#routing).
An external service mapped to a site service that exposes none of the external service's ports has no target, as for an [unmapped external service](../language/service.md#external-services).

### Endpoint addressing

The runtime MUST route each endpoint as follows:

| `remote_host` | routed |
| --- | --- |
| an IPv6 literal, on a host with IPv6 egress | natively, to that address |
| an IPv4 literal | through NAT64 |
| a name with AAAA records, on a host with IPv6 egress | natively, to the AAAA addresses |
| a name with A records and no usable AAAA records | through NAT64, to the A addresses |
| a mesh name | over the [mesh](../overview.md#mesh), as [mesh endpoints](#mesh-endpoints) specifies |

On a host without IPv6 egress, AAAA records are unusable.
The runtime MUST route through NAT64 by embedding the IPv4 address in the Well-Known Prefix.
Traffic to an [exposed](../mesh/services.md#exposed-services) site service MUST go to the same addresses, but goes to an IPv4 address natively, with or without NAT64.
While the host's [IPv6 egress](nat64.md#ipv6-egress) is undetermined, the runtime MUST route endpoints as for a host without IPv6 egress, as the resolver synthesises for one.

The runtime MUST disregard an address in the [mesh prefix](../mesh/addresses.md#mesh-addresses) that a DNS name resolves to, as though the lookup had not returned it.

A lookup of a name is unanswered when it returned no records from either address family, whether a family's lookup failed or both returned no records.

The runtime MUST report an endpoint as unroutable when it needs NAT64 and NAT64 is not [active](nat64.md#active-nat64), or when the host has no IPv6 egress and the endpoint is an IPv6 literal or a name with only AAAA records.
The runtime MUST report an endpoint as unresolvable when 5 consecutive lookups of its name have been unanswered.
The runtime MUST report an endpoint whose `remote_host` is a mesh name as unroutable when the host is not in a mesh with that node, or does not [trust](../mesh/trust.md#trusted-nodes) it.
An unroutable or unresolvable endpoint MUST raise the [site service faults](faults.md#ingress-and-service-faults) for its site service.
An unroutable or unresolvable endpoint MUST NOT affect the routing of other endpoints, site services or apps.

### Mesh endpoints

An endpoint whose `remote_host` is a [mesh name](../mesh/addresses.md#mesh-names) is a [link](../mesh/services.md#links): `remote_port` is the port of the peer's [exposed service](../mesh/services.md#exposed-services).
When an operator adds one, the runtime MUST record with it the whole [node ID](../mesh/identity.md#node-id) of the node that the name stands for, and MUST refuse the endpoint where it knows no such node.
The runtime MUST NOT route the endpoint to a node with any other node ID, and MUST NOT look its name up in DNS.
A link MUST be a `tcp` or `udp` endpoint, and MUST NOT be to the host itself.
A link whose peer refuses it is reported as [links](../mesh/services.md#links) sets out.

> [!NOTE]
> A mesh name holds only part of a node ID, so the whole of it is kept to tell a node from one made to look like it.
> An endpoint that gave a peer's mesh address, or a DNS name for it, would reach the peer with no node ID to hold it to, so a mesh name is the only way to give one.

### Partial DNS answers

The runtime MUST resolve a name from the address families whose lookups succeeded.
When the lookup for one family fails and the other returns records, the runtime MUST resolve the endpoint from those records together with the failed family's last answer.
The runtime MUST keep the failed family's last answer, and MUST route traffic to it as [endpoint addressing](#endpoint-addressing) specifies for a fresh answer.
A failed lookup MUST NOT be recorded as the family having no records.

After a lookup in which a family failed, the runtime MUST look the name up again within 10 seconds, whatever the lifetime of the records returned.
The runtime SHOULD wait at least 5 seconds before that lookup.

A partial answer is not an [unanswered](#endpoint-addressing) lookup, and ends any run of consecutive unanswered lookups.
The [`/services/site/resolver-status`](../interface/services.md#resolver-status) method MUST name each family whose most recent lookup failed.

### Site service lifecycle

The runtime MUST create and delete site services, and add and remove their endpoints, only on operator commands.

The runtime MUST reject the deletion of a site service while an external service mapping targets it, or while it is the target of an [exposed service](../mesh/services.md#exposed-services).
Deleting a site service MUST remove it and its endpoints.

The runtime MUST emit an event and record an audit log entry when a site service is created or deleted, and when an endpoint is added or removed.
An endpoint event MUST identify the site service and the endpoint's `(service_port, protocol, remote_host, remote_port)`, and for a [link](#mesh-endpoints) the node ID recorded with it.

After each endpoint is added or removed, the runtime SHOULD begin a reconciliation loop iteration without waiting for the next one to fall due.

### Unreadable site services

While the runtime cannot read the site services or the external service mappings, it MUST hold a [`site_services_unreadable`](faults.md#host-faults) fault.
In an iteration that cannot read them, the runtime MUST NOT apply the routes or the packet-filtering rules, as for an app whose contribution it cannot compute when [applying absolute state](reconciliation.md#applying-absolute-state).
In such an iteration, the runtime MUST NOT file or clear a [`site_service_endpoint_unresolvable`](faults.md#ingress-and-service-faults), `site_service_endpoint_unroutable` or `site_service_endpoint_refused` fault.
In such an iteration, the runtime MUST NOT change the [lifecycle state](lifecycle.md#services) of an external service.

> [!NOTE]
> A site service or mapping that cannot be read and one that has been deleted look the same once applied, so the routes and the packet-filtering rules stay as last applied until they can be read again.

## Site ingresses

A site ingress has a name, a hostname, an optional description, a TLS provisioning mode, a source, and zero or more attachments.

### Sources

A site ingress is either manual or discovered.
The runtime MUST create, update and delete a manual site ingress only on operator commands.
The runtime MUST create, update and delete a discovered site ingress only on its discovery provider's report.
A discovered site ingress carries its provider's name and a provider key that stays the same when the hostname changes.

The runtime MUST reject an operator command to delete a discovered site ingress while its discovery provider still reports it.
When a discovery provider stops reporting a site ingress it created without reporting a different identity, the runtime MUST mark the site ingress stale and MUST NOT delete it.
The runtime MUST NOT serve a stale site ingress.
The runtime MUST serve it again once its provider reports it.

Deleting a site ingress MUST delete its attachments.

### TLS provisioning modes

| mode | certificate for the hostname |
| --- | --- |
| `acme` | issued by a public certificate authority over ACME |
| `internal` | issued by the runtime's internal certificate authority |
| `tailscale` | obtained from the discovery provider's own certificate facility; valid only on a site ingress discovered by the [Tailscale discovery provider](#tailscale-discovery) |
| `none` | none; no attachment terminates TLS |

An `http` or `http2` attachment on a site ingress whose mode is `none` is a [plaintext ingress](proxy.md#plaintext-ingresses).

### Attachments

An attachment is keyed by `(port, protocol)` within its site ingress, and its target is one of:

| target | effect |
| --- | --- |
| forward | traffic for the attachment's port and protocol is routed to a named service of a named app |
| redirect | requests for the attachment's port and protocol are answered with a redirect to a configured URL, with a configured status code, optionally keeping the request's path and query |

An attachment's protocol is one of:

| protocol | the attachment accepts | a forward target's service receives |
| --- | --- | --- |
| `tcp` | TCP connections, passed through without TLS termination | the TCP stream as it arrived |
| `udp` | UDP datagrams, passed through without DTLS termination | the datagrams as they arrived |
| `http` | HTTP, over TLS unless the site ingress's mode is `none` | plaintext HTTP/1.1 |
| `http2` | HTTP, over TLS unless the site ingress's mode is `none` | cleartext HTTP/2 |

The runtime MUST serve a redirect target only on an `http` or `http2` attachment.

An `http` or `http2` forward target's requests are routed to the target service as for any HTTP-terminating ingress, as [route emission](proxy.md#route-emission) specifies.
A `tcp` or `udp` forward target's traffic reaches one service port of the target service, its forwarded port.
The forwarded port MUST be the service port of the first binding of the target service that a pod of the target app makes.
The runtime MUST look for that binding in the app's Deployments and then its Jobs, each in ascending byte order of name.
Within a pod, the runtime MUST take the pod's [port bindings](../language/pod.md#port-bindings) of the attachment's transport, in the order the script made them, before the pod's HTTP route bindings.
A `udp` attachment's transport is UDP, and every other attachment's is TCP.
The runtime MUST NOT take an HTTP route binding for a `udp` attachment.
The runtime MUST leave out of the proxy configuration a forward attachment whose target service no pod of the target app binds.

Where a redirect target keeps the request's path and query, the runtime MUST answer with a `Location` of the configured URL with any trailing `/` removed, followed by the request-target as it arrived, without decoding or normalising it, as for a [redirect route](proxy.md#redirect-routes).
Where it does not, the runtime MUST answer with a `Location` of the configured URL as given.

An attachment takes its hostname and TLS provisioning mode from its site ingress.
A site ingress MAY carry several attachments that differ in `(port, protocol)`.

The runtime MUST emit an event and record an audit log entry when a site ingress is created, updated or deleted, by an operator or by a discovery provider, and when an attachment is added, updated or removed.
The event MUST identify the site ingress, and for an attachment the `(port, protocol)` and the target.

### Tailscale discovery

The Tailscale discovery provider maintains one discovered site ingress, named `tailscale`, for the host's identity on its tailnet.
Its hostname MUST be the host's tailnet DNS name, and its provider key the host's stable Tailscale node identity.

When the node is renamed, the runtime MUST update the site ingress's hostname in place and keep its attachments.
When the node identity changes, the runtime MUST delete the discovered site ingress and create a new one.
When the provider reports that the node is logged out or has no identity, the site ingress becomes stale.

The discovered site ingress's certificate is obtained as [Tailscale certificates](tls/certificates.md#tailscale-certificates) specifies.

### Ingress conflicts

When an app's ingress and a site ingress attachment make [conflicting claims](proxy.md#shared-ports) on a port, the runtime MUST leave both out of the proxy configuration for as long as the conflict lasts.
The runtime MUST raise the [`ingress_conflict`](faults.md#ingress-and-service-faults) fault for each side.

When two site ingress attachments make conflicting claims on a port, whether they belong to one site ingress or to two, the runtime MUST serve the attachment created first, and MUST leave the other out of the proxy configuration.
The runtime MUST raise the `ingress_conflict` fault for the site ingress whose attachment it leaves out.
Once the served attachment no longer makes a conflicting claim, the runtime MUST serve the other.

A conflict on one port MUST NOT affect the serving of other ports on the same hostname, nor of claims on the same port that do not conflict.

In an iteration that cannot compute the ingresses of every contributing app, the runtime MUST NOT file or clear an `ingress_conflict` fault, as for an apply it withholds when [applying absolute state](reconciliation.md#applying-absolute-state).

### Unreadable site ingresses

While the runtime cannot read the site ingresses or their attachments, it MUST hold a [`site_ingresses_unreadable`](faults.md#host-faults) fault.
In an iteration that cannot read them, the runtime MUST NOT apply the proxy configuration or the packet-filtering rules, as for an app whose contribution it cannot compute when [applying absolute state](reconciliation.md#applying-absolute-state).
In such an iteration, the runtime MUST NOT file or clear an [`ingress_conflict`](faults.md#ingress-and-service-faults) or `site_ingress_target_missing` fault.
In such an iteration, the runtime MUST NOT clear a [`cert_issue_failed`](faults.md#certificate-faults) fault on the ground that no ingress needs a certificate for its hostname.

> [!NOTE]
> A site ingress that cannot be read and one that has been deleted look the same once applied, so the proxy and the redirected ports stay as last applied until the site ingresses can be read again.
