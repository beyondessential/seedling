---
id: SVCM
---

# Service methods

Applies to the [Operator Interface](../overview.md#operator-interface) methods through which an operator manages [site services](../runtime/site-resources.md#site-service), lists the services apps declare, and maps apps' [external services](../language/service.md#external-service).

## Borrowed terms

| term | meaning |
| --- | --- |
| IPv6 text form | the textual representation of an IPv6 address, as defined in [RFC 4291](https://www.rfc-editor.org/rfc/rfc4291) section 2.2 |
| IPv4-mapped IPv6 address | an IPv6 address carrying an IPv4 address in its low 32 bits under the prefix `::ffff:0:0/96`, as defined in [RFC 4291](https://www.rfc-editor.org/rfc/rfc4291) section 2.5.5.2 |
| `.localhost` name | a DNS name in the `localhost.` special-use domain, which resolves to a loopback address, as defined in [RFC 6761](https://www.rfc-editor.org/rfc/rfc6761) section 6.3 |

## Service targets

A service target names the service an external service mapping routes to.
It is a JSON object whose `kind` member selects its other members.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `kind` | string | yes | `"site"` or `"app"` |
| `name` | string | with `kind` `"site"` | the site service's name |
| `app` | string | with `kind` `"app"` | the name of the app declaring the service |
| `service` | string | with `kind` `"app"` | the service's name, as the app declares it |

The server MUST refuse a service target whose `kind` is neither value, or which lacks a member its `kind` requires, with `requirements_invalid`.
The server MUST refuse a service target whose `name`, `app` or `service` breaks the [name rules](../language/overview.md#names) with `requirements_invalid`.

A service target exists when its `kind` is `"site"` and a site service named `name` exists, or when its `kind` is `"app"`, an app named `app` is registered, and that app's current definition declares a service named `service`.

## Endpoint objects

An endpoint object carries the members of a [site service endpoint](../runtime/site-resources.md#site-services).

| member | type | required | meaning |
| --- | --- | --- | --- |
| `service_port` | integer | yes | the port on which the site service exposes the endpoint, from 1 to 65535 |
| `protocol` | string | yes | `"tcp"`, `"udp"` or `"http"` |
| `remote_host` | string | yes | the address traffic is forwarded to |
| `remote_port` | integer | yes | the port traffic is forwarded to, from 1 to 65535 |

An endpoint is identified by all four members together.

`remote_host` MUST be one of:

- an IPv6 address in the IPv6 text form, with no enclosing brackets and no zone index, other than the loopback address `::1`, the unspecified address `::`, an IPv4-mapped IPv6 address within `::ffff:127.0.0.0/104`, and an address in the [mesh prefix](../mesh/addresses.md#mesh-addresses);
- an IPv4 address as four decimal numbers from 0 to 255 separated by dots, none with a leading zero, outside the loopback range `127.0.0.0/8` and other than the unspecified address `0.0.0.0`;
- a DNS name.

A DNS name, for `remote_host`, is a string of at most 253 characters made of labels separated by single dots, with no leading or trailing dot.
Each label MUST be 1 to 63 characters of ASCII letters, ASCII digits and hyphens, and MUST NOT begin or end with a hyphen.
The name MUST contain at least one ASCII letter.
The name MUST NOT be `localhost` or a `.localhost` name, compared case-insensitively.

> [!NOTE]
> An endpoint is reached from a pod's network, where `localhost`, a `.localhost` name, a loopback address or an unspecified address would name the pod and not the operator's machine.
> A name of digits and dots alone would be read as a malformed IPv4 address.

A DNS name ending in `.mesh.internal` is a [mesh name](../mesh/addresses.md#mesh-names), and the endpoint is a [link](../mesh/services.md#links).
The server MUST refuse such an endpoint with `requirements_invalid` where its `protocol` is `"http"`, where the runtime knows no node of that name, where the name is that of one of the host's own [identities](../mesh/identity.md#several-identities), or where the site service is [exposed](../mesh/services.md#exposed-services).
While the runtime cannot ask the [mesh process](../mesh/overview.md#mesh-process) which nodes it knows, the server MUST refuse to add a link with `mesh_unavailable`.

How the runtime routes each form of `remote_host` is specified in [endpoint addressing](../runtime/site-resources.md#endpoint-addressing).

The server MUST refuse an endpoint object that breaks any rule above with `requirements_invalid`, whose `message` names the offending member.

## Site service creation

`/services/site/create` creates a site service.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the site service's name |
| `description` | string | no | a description of the site service for operators |
| `endpoints` | array of [endpoint objects](#endpoint-objects) | no, default empty | the site service's endpoints |

The server MUST refuse a `name` that breaks the [name rules](../language/overview.md#names) with `requirements_invalid`.
The server MUST refuse a `name` under which a site service exists with `requirements_invalid`.
A site service MAY be created with [no endpoints](../runtime/site-resources.md#site-services).
The server MUST refuse `endpoints` holding two identical endpoints with `requirements_invalid`.

The runtime MUST store the site service and all its endpoints in one step, so that a refused or failed request leaves none of them stored.

On success the result is `{ "created": true }`.
The server MUST then emit a `SiteServiceCreated` [event](events.md#site-resource-events), followed by one `SiteServiceEndpointAdded` event for each endpoint.
Each event carries the request's [actor](wire.md#actor-attribution), and the [audit log](../runtime/audit-log.md#entries) records each.

## Site service listing

`/services/site/list` takes no parameters.
Its result is an array with one record for each site service, ordered by name in ascending byte order.

| member | type | meaning |
| --- | --- | --- |
| `name` | string | the site service's name |
| `description` | string | the site service's description; absent where it has none |
| `created_at` | string | when the site service was created, as an [RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) timestamp |
| `endpoints` | array of [endpoint objects](#endpoint-objects) | the site service's endpoints, ordered by `service_port`, then `protocol`, `remote_host` and `remote_port`, the numbers in ascending order and the strings in ascending byte order |

An endpoint object in this listing that is a [link](../mesh/services.md#links) MUST also have `node_id`, the [node ID](../mesh/identity.md#node-id) recorded with it.

The method emits no event and records no audit entry.

## Site service deletion

`/services/site/delete` deletes a site service and its endpoints.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the site service's name |

The server MUST refuse a `name` that breaks the name rules with `requirements_invalid`.
The server MUST refuse a `name` under which no site service exists with `not_found`.
The server MUST refuse the request with `requirements_invalid` while an external service mapping targets the site service, as [site service lifecycle](../runtime/site-resources.md#site-service-lifecycle) requires, and its `message` MUST name such a mapping's app and external name.
The server MUST likewise refuse it while the site service is the target of an [exposed service](../mesh/services.md#exposed-services), and its `message` MUST name that service.
The runtime MUST check for mappings and exposed services and delete the site service as one indivisible step, so that nothing is left targeting a deleted site service.

On success the result is `{ "deleted": true }`.
The server MUST then emit a `SiteServiceDeleted` [event](events.md#site-resource-events) carrying the request's actor, which the audit log records.

## Site service endpoint changes

`/services/site/endpoint/add` adds an endpoint to a site service, and `/services/site/endpoint/remove` removes one.
Both take the members of an [endpoint object](#endpoint-objects) together with the site service's name.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `name` | string | yes | the site service's name |
| `service_port` | integer | yes | as in an endpoint object |
| `protocol` | string | yes | as in an endpoint object |
| `remote_host` | string | yes | as in an endpoint object |
| `remote_port` | integer | yes | as in an endpoint object |

For either method, the server MUST refuse a `name` that breaks the name rules with `requirements_invalid`, and a `name` under which no site service exists with `not_found`.

For `/services/site/endpoint/add`, the server MUST refuse an endpoint that breaks the [endpoint object](#endpoint-objects) rules with `requirements_invalid`.
The server MUST refuse an endpoint the site service already has with `requirements_invalid`.
On success the result is `{ "added": true }`.
The server MUST then emit a `SiteServiceEndpointAdded` [event](events.md#site-resource-events) carrying the request's actor, which the audit log records.

For `/services/site/endpoint/remove`, the server MUST refuse an endpoint the site service does not have with `not_found`.
On success the result is `{ "removed": true }`.
The server MUST then emit a `SiteServiceEndpointRemoved` event carrying the request's actor, which the audit log records.

## Resolver status

`/services/site/resolver-status` reports the runtime's resolution of the DNS names that site service endpoints give as their `remote_host`.
It takes no parameters.
Its result is `{ "entries": [ ... ] }`, with one entry for each such DNS name, [mesh names](../mesh/addresses.md#mesh-names) apart, that the runtime has looked up at least once, ordered by `host` in ascending byte order.

| member | type | meaning |
| --- | --- | --- |
| `host` | string | the DNS name |
| `aaaa` | array of strings | the IPv6 addresses the runtime holds for the name from AAAA records, each in the IPv6 text form |
| `a` | array of strings | the IPv4 addresses the runtime holds for the name from A records, each in dotted decimal form |
| `last_attempt_failed` | boolean | `true` where the most recent lookup of the name returned no records and at least one family's lookup failed |
| `failed_families` | array of strings | the address families whose most recent lookup failed, each `"AAAA"` or `"A"`, in ascending byte order, and empty where none did |
| `age_seconds` | integer | the whole seconds since the most recent lookup of the name |
| `ttl_remaining_seconds` | integer | the whole seconds until the runtime's answer for the name expires and it looks the name up again |

For each family `failed_families` names, `aaaa` or `a` holds that family's last answer, as [partial DNS answers](../runtime/site-resources.md#partial-dns-answers) specifies.
A DNS name, other than a mesh name, that an endpoint gives and that has no entry has not yet been looked up.

The method emits no event and records no audit entry.

## App service listing

`/services/app/list` lists every named service the registered apps declare, and `/services/exported/list` lists those of them that are [exported](../language/service.md#export).
Neither takes parameters.

The result of each is an array with one record for each service in the current definition of each registered app, ordered by app name and then by service name, each in ascending byte order.
The result of `/services/exported/list` MUST hold only exported services.

| member | type | meaning |
| --- | --- | --- |
| `app` | string | the name of the app declaring the service |
| `service_name` | string | the service's name |
| `http` | boolean | whether the service is an [HTTP service](../language/http-service.md#http-service) |
| `exported` | boolean | whether the service is exported; present in `/services/app/list` only |
| `ports` | array | each port of the service that a pod of its app [binds](../language/pod.md#port-bindings), as an object with `port`, an integer, and `protocol`, `"tcp"` or `"udp"`, a port bound for HTTP being `"tcp"`; ordered by port and then by protocol |
| `description` | string | the service's export description; absent where the service is not exported or was exported with none |

Neither method emits an event or records an audit entry.

## Mapping creation

`/services/external/map` maps an app's external service to a target.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app's name |
| `external_name` | string | yes | the external service's name |
| `target` | [service target](#service-targets) | yes | the service to route the external service to |

The server MUST refuse an `app` or `external_name` that breaks the name rules with `requirements_invalid`.
The server MUST refuse an `app` that is not registered with `not_found`.
The server MUST refuse the request with `requirements_invalid` if the app's external service of that name is already mapped.
The server MUST refuse a `target` that does not [exist](#service-targets) with `requirements_invalid`.

On success the result is `{ "mapped": true }`.
The server MUST then emit an `ExternalServiceMapped` [event](events.md#site-resource-events) carrying the request's actor, which the audit log records.
The runtime routes the external service's traffic to the target as [external services](../language/service.md#external-services) specifies.

## Remapping

`/services/external/remap` replaces the target of an existing mapping.
It takes the parameters of [mapping creation](#mapping-creation).

The server MUST refuse an `app` or `external_name` that breaks the name rules with `requirements_invalid`.
The server MUST refuse an `app` that is not registered with `not_found`.
The server MUST refuse the request with `not_found` if the app's external service of that name is not mapped.
The server MUST refuse a `target` that does not exist with `requirements_invalid`.
The runtime MUST read the previous target and store the new one as one indivisible step.

On success the result is `{ "remapped": true }`.
The server MUST then emit an `ExternalServiceRemapped` [event](events.md#site-resource-events) carrying the new target, the previous target and the request's actor, which the audit log records.

## Unmapping

`/services/external/unmap` removes a mapping.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | yes | the app's name |
| `external_name` | string | yes | the external service's name |

The server MUST refuse an `app` or `external_name` that breaks the name rules with `requirements_invalid`.
The server MUST refuse the request with `requirements_invalid` while the app's current definition declares an external service named `external_name`.
The server MUST refuse the request with `not_found` if the app is not registered, or its external service of that name is not mapped.

On success the result is `{ "unmapped": true }`.
The server MUST then emit an `ExternalServiceUnmapped` [event](events.md#site-resource-events) carrying the request's actor, which the audit log records.

> [!NOTE]
> An operator retargets the mapping of an external service the app declares with [remapping](#remapping).
> An app's mappings are discarded when it is [deregistered](../runtime/app-teardown.md#deregistration).

## Mapping listing

`/services/external/list` lists external service mappings.

| member | type | required | meaning |
| --- | --- | --- | --- |
| `app` | string | no | restricts the list to that app's mappings |

The server MUST refuse an `app` that breaks the name rules with `requirements_invalid`.
The result is an array with one record for each mapping, ordered by app name and then by external name, each in ascending byte order.

| member | type | meaning |
| --- | --- | --- |
| `app` | string | the app's name |
| `external_name` | string | the external service's name |
| `target` | [service target](#service-targets) | the service the external service is mapped to |

The method emits no event and records no audit entry.

## Declared external services

`/services/external/declared` takes no parameters.
Its result is an array with one record for each external service in the current definition of each registered app, whether mapped or not, ordered by app name and then by external service name, each in ascending byte order.

| member | type | meaning |
| --- | --- | --- |
| `app` | string | the name of the app declaring the external service |
| `name` | string | the external service's name |
| `description` | string | the external service's [description](../language/overview.md#descriptions); absent where it has none |

The method emits no event and records no audit entry.
