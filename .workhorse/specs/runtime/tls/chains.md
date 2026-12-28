---
id: CHAIN
---

# TLS strategy chains

Applies to the order in which [strategies](certificates.md#strategy) are made responsible for a [managed hostname](certificates.md#managed-hostname)'s certificate, and when responsibility passes from one to the next.

## Terminology

### Strategy chain

The ordered list of strategies that may supply a hostname's certificate.

### Usable certificate

A certificate inside its validity window that has not been revoked.

### Cycle

One run of a hostname's strategy chain, from the moment its certificate needs replacing until a replacement arrives.

### Responsible strategy

The strategy in a hostname's chain that is working on the hostname's certificate during a cycle.

### Fall-through point

The moment responsibility passes from a strategy to the next one in its chain.

### Refusal

An answer from a strategy's issuing authority declining to issue for the hostname.

### Admission

Whether a strategy can supply a certificate for a hostname, as far as the runtime can tell without asking the strategy's issuing authority.

### Pinned hostname

A hostname for which an [operator](../../overview.md#operator) has chosen one strategy, by a [policy](certificates.md#policies) or by the [TLS provisioning mode](../site-resources.md#tls-provisioning-modes) of a site ingress.

## Strategy identifiers

| identifier | strategy |
| --- | --- |
| `tailscale` | a certificate from the host's Tailscale facility, per [Tailscale certificates](certificates.md#tailscale-certificates) |
| `internal` | a certificate from the ingress proxy's internal CA |
| `canopy` | Canopy, per [TCAN](canopy.md) |
| `acme` | a public certificate the runtime obtains through ACME DNS-01, per [ACME DNS-01 issuance](certificates.md#acme-dns-01-issuance) |
| `http01` | a public certificate the ingress proxy obtains through ACME HTTP-01 |

## Strategy admission

| strategy | admits a hostname when |
| --- | --- |
| `tailscale` | it is a [tailnet name](certificates.md#tailnet-name) |
| `internal` | it is an [internal name](certificates.md#internal-name), or is [pinned](#pinned-hostname) to `internal` |
| `canopy` | [Canopy applies to it](canopy.md#applicability-and-availability) |
| `acme` | it is neither a tailnet name nor an internal name, and a [DNS provider](certificates.md#dns-providers) holds a zone covering it |
| `http01` | it is neither a tailnet name nor an internal name |

The admission of a strategy is undetermined while the runtime cannot read what it rests on.
The runtime MUST NOT treat an undetermined admission as the strategy not admitting the hostname.
The runtime MUST NOT ask a strategy about a hostname while the strategy's admission is undetermined.
An app whose definition the runtime cannot read declares nothing for this purpose, and MUST NOT make an admission undetermined.

> [!NOTE]
> Which hostnames such an app declares is not known, so counting it would leave every public name on the host waiting for it.

> [!NOTE]
> The [runtime](../../overview.md#runtime) cannot tell beforehand whether an HTTP-01 challenge would reach the host, so `http01` admits every public name and comes last.
> A certificate from the internal CA is one that clients elsewhere reject, so a public name is given one only where an operator asks for it.

## Default chain

The runtime MUST give the default chain to every managed hostname that is not pinned.
The default chain is the strategies that admit the hostname, or whose admission of it is undetermined, in the order of [strategy identifiers](#strategy-identifiers).

> [!NOTE]
> A tailnet name's chain is therefore `tailscale` alone and an internal name's is `internal` alone, while a public name's is as many of `canopy`, `acme` and `http01` as admit it.

The runtime MUST NOT ask Canopy or a public certificate authority about an internal name or a tailnet name.
A certificate from the internal CA MUST be obtained without contacting any external authority.

A stored certificate covering the hostname is not a step in a chain.
It serves for as long as [certificate selection](certificates.md#certificate-selection) picks it, and the chain runs when it needs replacing.

## Pinned chains

The chain of a pinned hostname is the strategy it is pinned to, alone, unless it is a [tailnet name](certificates.md#tailnet-name).
The chain of a tailnet name MUST be `tailscale` alone, whatever pins it.
A pinned hostname MUST NOT pass to any other strategy, including while the strategy it is pinned to does not admit it, is not available for it, or refuses it.

Where several pins apply to one hostname, the runtime MUST take the strategy from the first of these that gives one:

1. the TLS provisioning mode of a site ingress declaring the hostname;
2. the policy that [matches](certificates.md#policies) the hostname.

> [!NOTE]
> The runtime refuses an exact policy that disagrees with a site ingress's mode, as [conflicting pins](certificates.md#conflicting-pins) specifies, so for a mode an operator chose the order only ever sets it above a wildcard policy.

## Cycles

The runtime MUST start a cycle for a hostname when it has no usable certificate, and when the certificate serving it, of whatever origin, reaches its [renewal point](certificates.md#renewal-point).
The runtime MUST leave alone a hostname whose serving certificate is usable and has not reached its renewal point, whatever its chain would now resolve to.
A change in which strategies are available, such as the host enrolling in Canopy, an app gaining a Canopy type, a DNS provider being added or a hostname being pinned, MUST NOT start a cycle.

> [!NOTE]
> Replacing a working certificate early spends the issuing authority's capacity for no gain, and leaves no fallback if the new source then fails.

Where the certificate being replaced is one the runtime cannot renew by itself, such as a `manual` upload, the runtime MUST keep serving that certificate until a replacement outranks it.

If the runtime cannot read the certificate the ingress proxy holds for a hostname, it MUST NOT treat the hostname as having no certificate, and MUST NOT start a cycle on that account.
An operator retry MUST start a cycle regardless.

The runtime MUST record durably, for a hostname in a cycle, any position the clock does not determine: a refusal, a revocation, and an open order.
After a restart, the runtime MUST resume each hostname at the position its record and the clock give.

## Fall-through

Within a cycle the chain's strategies are made responsible in order, starting with the first.
The responsible strategy MUST keep working on the hostname until it succeeds, refuses, or reaches its fall-through point.

A strategy's fall-through point is halfway between the moment it became responsible and the expiry of the certificate being replaced.
At that point the next strategy MUST become responsible.
The last strategy in a chain has no fall-through point.

> [!NOTE]
> With a renewal point two thirds of the way through a certificate's validity window, the first strategy falls through at five sixths of the window and the second at eleven twelfths.
> The rule is the same for every chain, so adding a strategy to a chain needs no new schedule.

Each strategy MUST become responsible at the moment its predecessor's fall-through point passed, not at the moment the runtime notices.

The runtime MUST discard an order open with a strategy that leaves the hostname's chain.
When the responsible strategy stops being in the hostname's chain during a cycle, the first strategy still in the chain that comes after it MUST become responsible at once, or, where none does, the first strategy in the chain.
For a hostname that has a certificate to replace, a strategy that joins the chain ahead of the responsible one MUST NOT become responsible until the next cycle.

When the certificate being replaced expires during a cycle, the cycle MUST continue, with the strategy then responsible still responsible.

> [!NOTE]
> Every fall-through point lies before the expiry, so the strategy responsible at that moment is normally the last in the chain.
> Going back to the first strategy would leave the hostname with one that had already failed to replace the certificate in time.

## Refusal handling

When a strategy refuses a hostname that has a certificate to replace, the next strategy MUST become responsible at once, without waiting for the fall-through point.

The runtime MUST treat as a refusal only an answer the strategy's issuing authority gave.
A failure, a timeout, an authority that could not be reached, and a strategy that could not be asked MUST NOT be treated as a refusal, and the responsible strategy MUST be tried again until its fall-through point.
Only `canopy` refuses, with the answers [TCAN](canopy.md#answers) classifies as refusals.
The runtime MUST treat every other strategy's unsuccessful attempt as a failure, whatever its cause.

> [!NOTE]
> What a public certificate authority declines over DNS-01 it would most likely decline over HTTP-01 too, so passing the hostname on early gains nothing.
> The runtime learns nothing of an attempt the ingress proxy makes beyond whether the proxy holds a certificate.

## Hostnames with no certificate

A hostname has no certificate to replace when it has none, or when its last one expired without the runtime having started a cycle to replace it.
The runtime MUST NOT make such a hostname wait for a fall-through point.
The strategy responsible for it is the first in its chain that is available for it, so a strategy that joins the chain ahead of that one becomes responsible at once.

A certificate revoked by its issuer MUST still count as the certificate being replaced, and [Canopy revocation](canopy.md#revocation) applies.

For a hostname with no certificate to replace:

- a strategy that is available for it and refuses or fails MUST be asked again no sooner than the [after-failure interval](certificates.md#after-failure-interval), and the hostname MUST NOT pass to the next strategy;
- a strategy that is not available for it MUST be skipped at once, and the next strategy made responsible;
- a hostname with an order open with a strategy MUST stay with that strategy until the order resolves or is [discarded](canopy.md#registration-changes), even if the strategy stops being available meanwhile, for as long as the strategy is in its chain.

A strategy other than Canopy is available for every hostname it admits.
A strategy whose [admission](#strategy-admission) is undetermined is not one that is not available, so the hostname MUST wait at it without a request being made until the admission is determined.

> [!NOTE]
> A hostname with no certificate therefore stays with the first strategy that admits it until that strategy delivers, whether it is waiting for an administrator to authorise a name in Canopy or for an operator to correct a DNS provider's credentials.
> An operator who wants another strategy pins the hostname to it.
> The same holds where a certificate ran out while the host was switched off or while nothing declared the hostname, since no strategy had been given the chance to replace it.

Canopy is not available for a hostname while the host is not [enrolled](../canopy.md#enrolled), except as the only strategy in its chain.
A host whose [registration cannot be read](../canopy.md#unreadable-registration) is not one that is not enrolled, so Canopy stays responsible for such a hostname, and it waits without a request being made until the registration is read, replaced or discarded.

> [!NOTE]
> Passing the hostname on would act on not knowing whether the host is enrolled as though it were known not to be.

## Return to the first strategy

A hostname that passed to a later strategy MUST stay with it until the next cycle starts, and the first strategy MUST be responsible again then.
An operator retry of the hostname, per [retries](certificates.md#retry-blocks-and-retries), MUST start a cycle at once, from the first strategy.
When the hostname's last certificate has expired, the runtime MUST treat a hostname retried this way as one with [no certificate to replace](#hostnames-with-no-certificate).

## Proxy strategies

The ingress proxy carries out `http01` and `internal`.
The ingress proxy MUST NOT order or renew a certificate through `http01` for a hostname unless `http01` is the responsible strategy, or no strategy precedes it in the hostname's chain.
The proxy's own renewal schedule therefore MUST NOT start a cycle, and the proxy MUST NOT give a hostname an HTTP-01 certificate while an earlier strategy in its chain is responsible for it.

The ingress proxy MUST NOT order a certificate for a hostname whose chain holds no strategy the proxy carries out.
Such a hostname is served the runtime-managed certificate a [lookup](certificates.md#serving) answers with, once the runtime holds one.

The ingress proxy MUST obtain the certificate of a hostname whose chain is `internal` from its internal CA, whatever the hostname, and MUST NOT request one for it from a public certificate authority.

The runtime MUST NOT take a certificate the proxy holds out of service to enforce this.
For a hostname whose proxy-held certificate needs holding back, the runtime MUST instead set the proxy's renewal to begin no earlier than the moment the strategies before `http01` reach their fall-through points.

Where no fall-through point says when `http01` becomes responsible, as for a hostname pinned to a strategy the proxy does not carry out, the runtime MUST hold the proxy's renewal back until one ten-thousandth of the held certificate's validity window remains, and no further.

> [!NOTE]
> The proxy cannot be told never to renew, so the least window it accepts is the bound.

For a hostname the proxy holds no certificate for, the runtime MUST withhold the proxy's own ordering while a strategy before `http01` is responsible, and at all times for a hostname whose chain holds no strategy the proxy carries out.
If the runtime cannot decide whether to withhold, it MUST let the proxy order.
The runtime MUST withhold the proxy's ordering for a hostname waiting at a strategy whose admission is undetermined, since that strategy is responsible for it.

> [!NOTE]
> Letting the proxy order early costs one certificate ordered sooner than the chain would like; withholding wrongly leaves the hostname served nothing.

A hostname whose only covering certificate is staged to begin later, and whose chain holds a strategy the proxy carries out, MUST NOT have the proxy held back while it waits, since that certificate cannot be served before it begins.
