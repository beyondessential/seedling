# Test cases: one certificate cascade for app and site ingresses

## Choosing a strategy (verifies spec: CHAIN, TLS)

- [x] The default chain holds the strategies that admit the hostname, in order: Canopy, ACME DNS-01, HTTP-01
- [x] Tailnet names always use Tailscale and internal names always use the internal CA, whatever pins them
- [x] A pinned hostname has its strategy alone, whether or not that strategy admits it
- [x] A site ingress's mode pins ahead of a wildcard policy, and a policy's DNS provider still holds for it
- [x] The longest zone covering a hostname decides the DNS provider
- [x] While a DNS provider has never been read, the hostname waits instead of passing to HTTP-01
- [x] The proxy orders nothing while a strategy ahead of its own is responsible, or where none in the chain is its own

## Renewal, expiry and restarts (verifies spec: CHAIN)

- [x] A certificate that expires during a cycle leaves the hostname with the strategy it had reached, including across a restart
- [x] A certificate that expired with no cycle started, as on a host switched off throughout, is treated as no certificate
- [x] An operator retry after expiry starts as though there were no certificate
- [x] A strategy that leaves the chain hands over at once, and one that joins ahead does not take over a cycle under way
- [x] A public name moved to the internal CA keeps its public certificate until its renewal point
- [x] Pinning a hostname away from Canopy ends its open order, and no other hostname's

## ACME DNS-01 (verifies spec: TLS, FLT)

- [x] A hostname a provider's zone covers is issued for, and at most one issuance runs for it at a time
- [x] A failed issuance is faulted and not repeated until the interval ends, unless an operator retries
- [x] A hostname pinned to `acme` with no covering zone is faulted until one covers it
- [x] An issuance with no contact email is faulted until the hostname needs none
- [x] A provider that cannot be read keeps the zones last read, and `dns_provider_unreadable` is filed
- [x] Adding a DNS provider sets no policy

## Site ingresses (verifies spec: TLS, FLT)

- [x] A site ingress declares its hostname only while it serves TLS on it
- [x] A policy and a site ingress mode that contradict each other are refused from either side, naming the other, and nothing changes
- [x] Certificate faults for a site ingress are held against it, and clear once it stops declaring its hostname
- [x] A hostname pinned to Canopy on a host not enrolled is faulted, and stays with Canopy
- [x] While site ingresses cannot be read, the proxy keeps what it was last told

## Canopy DNS names (verifies spec: CDNS)

- [x] A site ingress with an attachment makes its hostname a candidate, and does not count towards the application type
- [x] A name that gains or loses its type is registered again without a withdrawal, and one that changes type is withdrawn first
- [x] A registration without a type keeps the type the name is held under
- [x] While site ingresses cannot be read, no name is withdrawn for being absent

## Existing hosts

- [x] Stored policies, modes and chain positions become the strategies they meant
- [x] The `*` policy the runtime made with a DNS provider is dropped, and one an operator wrote is kept

## Console (verifies spec: UI)

- [x] In a browser against a running daemon, a site ingress pinned to the internal CA shows on the certificates page with its pin, and a contradictory policy is refused naming the ingress
- [x] The DNS names page shows the site ingresses declaring a hostname beside its apps
- [x] The DNS providers page shows the zones read from each provider
- [x] A manual site ingress is offered every mode it can have, and its mode can be changed alone
