# Tamanu health on Seedling

## Tech notes

### Where the Tamanu checks run

Tamanu's checks run inside the Tamanu app, not in Seedling.
The Tamanu definition fetches bestool and keeps it updated itself (a scheduled job, or a self-updating copy in a small volume), and runs alertd in a limited configuration from a pod that declares `pod.reports_checks()`.
Seedling's share is generic: the `PUT /checks` route on the metadata endpoint, resource-level Canopy types, per-application grading, and forwarding reported checks to Canopy under their source.

### bestool's side

The limited alertd configuration is bestool work, recorded on this card as needing a card of its own.
It is described by a rule rather than a list of checks, since bestool adds checks often:

- it runs application checks only, for any application type it knows, and posts them to `localmeta` under the `alertd` source with type-qualified names;
- it leaves out checks of what Seedling runs or reports itself: the host, the containers and their versions, ingress, certificates and resource use. Seedling's own reports are the reference for what that covers (the Canopy reporting spec and the host checks spec), not an enumeration kept here;
- what it sends beyond that is filtered by Seedling: checks for types the app does not declare are set aside and named in the answer, so the same configuration runs on any host.

