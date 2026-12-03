# Publish DNS names through Canopy

Scenarios that verify the card, ticked where an automated test covers them.

## Settings and addresses

- [x] Addresses are stored canonically, IPv4-mapped as IPv4, in the order given (verifies spec: CDNS)
- [x] Unspecified, loopback, multicast, link-local, broadcast and duplicate addresses are refused, each named (verifies spec: CDNS)
- [x] Publishing cannot be turned on with no addresses, nor the addresses emptied while it is on (verifies spec: CDNS)
- [x] A settings change clears every refusal wait; a no-op moves nothing and emits no event (verifies spec: CDNS, CNPM)

## Publishing and withdrawing

- [x] A candidate is registered once under the type its apps share, then left until due (verifies spec: CDNS)
- [x] Internal names and apps without a Canopy type are not candidates (verifies spec: CDNS)
- [x] Changed addresses register at once; an unpublished name is asked about hourly; an accepted one daily (verifies spec: CDNS)
- [x] Turning publishing off withdraws every held name under its type (verifies spec: CDNS)
- [x] A hostname an app stops declaring is withdrawn (verifies spec: CDNS)
- [x] Nothing is withdrawn while a registered app cannot be read (verifies spec: CDNS)
- [x] A type change withdraws under the old type, then registers under the new (verifies spec: CDNS)
- [x] A registration whose answer is lost is withdrawn as if accepted (verifies spec: CDNS)
- [x] A tick asks at most eight and the next resumes after the last asked (verifies spec: CDNS)
- [x] No registration on a tick whose Seedling report failed (verifies spec: CDNS)
- [x] The request body is Canopy's documented one (verifies spec: CDNS)

## Answers and the fault

- [x] Only the tabled status and cause pairs are refusals; contact failures are told from unreadable answers (verifies spec: CDNS)
- [x] A denial ends the accepted name, waits an hour, files nothing, and a retry clears the wait (verifies spec: CDNS, CNPM)
- [x] A refused registration's wait never holds a withdrawal, and a refused withdrawal's never holds a registration (verifies spec: CDNS)
- [x] A day of errors files `canopy_dns_failed` against the app with the latest reason; an accepted answer clears it (verifies spec: CDNS, FLT)
- [x] The fault moves to `_system` while no app declares the name, and clears when nothing is left to ask (verifies spec: CDNS, FLT)
- [x] Deregistering discards the records and keeps the settings (verifies spec: CDNS)

## Suggestions and status

- [x] A suggestion looks the public address up while not enrolled, and the tick keeps what it found (verifies spec: CDNS, HOST)
- [x] Nothing public is suggested without egress (verifies spec: CDNS)
- [x] Each hostname's state is the first of the table that applies (verifies spec: CNPM)
- [x] A mismatch needs a public address of the family and known local addresses (verifies spec: CDNS)

## CLI and console

- [x] `canopy dns addresses` takes exactly one source; while publishing is on it needs `--yes` and names what moves (verifies spec: CLI)
- [x] `canopy dns disable` without `--yes` names each name withdrawn (verifies spec: CLI)
- [x] Unenrol and enrol-over say which names stay published (verifies spec: CLI, UI)
- [x] The console shows states, reasons, mismatches and the not-enrolled and unreadable notices (verifies spec: UI)
- [x] Turning off needs `dangerous` mode and names the first five accepted names and how many others (verifies spec: UI)
- [x] Editing addresses uses `write` while off, confirms the move while on, and fills from a suggestion (verifies spec: UI)
- [x] Retry is offered for a hostname waiting after a refusal (verifies spec: UI)

## Manual

- [ ] Against a real Canopy: enable publishing on an enrolled host and see the name resolve at the addresses
- [ ] Against a real Canopy: turn publishing off and see the name withdrawn
- [ ] The console section matches the DNS names mockup in a browser
