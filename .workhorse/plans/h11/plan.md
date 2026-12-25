# Sidebar navigation: plan

Notes from the design conversation. The mockups in `.workhorse/design/mockups/h11/` show the layout; this holds what they do not say.

## Navigation

- Seedling's paths are flat (`/volumes`, `/postgres`), unlike Canopy's, so a section lists its pages rather than matching a path prefix. Existing paths stay.
- The current section is open unless closed by hand. A count inside a closed section shows on the section's heading: active faults on Logs, held volumes on Storage.
- Page headings take the sidebar's names, in sentence case.
- Canopy marks the current section in `secondary.main`. Seedling's design system leaves `secondary` unused, so the section takes `text.primary` and the page `primary.main`.
- The sidebar's grey background goes against the design system's "Don't tint chrome", which needs amending, along with its app bar and events sidebar entries.
- Metrics keeps the path `/host`, since Canopy links to it as the host's `metricsUrl`. Auth keeps `/keys`.
- The narrow-screen layout is in scope.
- `docs/deploying.md` mentions the console's host page twice.
- The sidebar does not collapse. With the events sidebar gone, a page beside an open shell keeps more room than it had with both sidebars open.

## Event history

- The Events page reaches back 90 days, matching how long the packaged log rotation keeps the audit log.
- The daemon keeps recent events in its database for that period and serves them from there. Reading the audit log back was the alternative, but its rotation belongs to the host and older files are compressed.
- The audit log stays as the full record.
- Stored events are masked as the event feed's and audit log's are.
- Web session events come from the web interface and never reach the daemon, so they show live and are missing from history.
- Web session events made up most of the feed in the snapshots, so the Sessions filter starts off.
- `/events/list` pages by `event_id`, a new integer on every event. The client also uses it to join the history to the live feed without duplicates. Taking the larger of the last stored id plus one and the current time in microseconds keeps it increasing across restarts, even after a failed write, and within what JSON numbers hold exactly.
- `/events/filters` gives the apps and actors to filter by, so deregistered apps stay selectable.
- The id is given as the event is sent, under one lock with the send, so ids follow the feed's order. A separate task then records events, as the audit log's does. Recording cannot happen inside the send: faults are filed, and so emit events, from the database thread itself.
- The gap marker takes the id just below the next recorded event's. At least one lost event had an id in that range, so it is free.
- All database work shares one thread, so a filtered listing reads and masks in batches with the thread released between them. One long scan would stall the reconciler.
- A failed write leaves an `EventsDropped` marker in the history and files `event_history_unavailable`.
- Stored events are bounded by age and by number. Measured with 500,000 generated events averaging 270 bytes, the table and its indexes take 227 MB. Reading all of them in batches of 2,000, as a text search with no match does, holds the database thread for under 2 ms at a time, so neither limit was changed.
- CLI: `events` alone keeps following the feed; `events list` and `events filters` are new.

## Infrastructure

- `/infra/status` reports only whether each component is running. Software, version, instance and start time are new, and need to reach the CLI too.
- `/infra/status` changes shape: each member becomes an object with its instances, so the CLI and console change with it.
- The daemon knows of the web interface only through `/server/web-listeners`, which gains the web interface's version and start time.
- The proxy's active instance is recorded in `caddy_state`. An upgrade is under way when both proxy containers run.
- Container inspection gives an image id but no reference, so the instance's image needs a new field. In our Caddy tags, `2.11.9-2` is Caddy 2.11.9 in our second build.
- Only the proxy runs two instances at once, during an upgrade. The resolver stops the old instance before starting the new one.
- Component names and versions come from `seedling_licences::INFRASTRUCTURE`, which G11 added for the About page and a test holds to the pinned images. It includes Tayga's version, which its digest-pinned image does not name. A version is read from a tag only for an instance running some other image.
- `INFRASTRUCTURE` also lists the proxy's plugins and Postgres. The Infrastructure page shows neither: plugins are on About, and clusters have the Postgres page.
- The web interface opens a connection to the daemon for each log or event stream and reports itself over every one. Connections with the same report count as one instance.
- The proxy and DNS graphs move here from the Metrics page. Their metrics are already sampled.

## TLS pages

- Adding the first DNS provider can create a `*` policy, which is then on another page (TLS certificates). The DNS providers page says so when it happens, from the `auto_policy_created` the upsert already returns.

## Split off

- J11: one Logs page across every app and component, in the Logs section.

## Build order

Daemon first, then the web interface and CLI, then the console. The sidebar and the page moves need nothing from the daemon, so they can go ahead of or beside it. Events and Infrastructure need the first three sections. The events sidebar is removed only once both those pages exist, so nothing it shows is lost part way.

## Checklist: event history (daemon)

- [x] `crates/protocol/src/events.rs`: send each event with its `event_id`, seeded when the channel is made, and serialise it as a member of the event. Update the subscribers that match on `OiEvent` (feed, audit log, redaction, actions, tests)
- [x] Test that ids increase across threads, across a restart, and when the clock goes back
- [x] New migration (v101, or the next free number after merging main): event table keyed by `event_id`, with the time, type, app, actor kind and id, and the masked event, indexed for the filters and for deletion by age
- [x] New `crates/core/src/runtime/event_history.rs`: record, list, filters, and highest id for seeding the channel
- [x] Recorder task beside the audit task in `crates/daemon/src/main.rs`, masking through `masked_event` in `oi/redaction.rs`
- [x] Failure path: file `event_history_unavailable` with its count, count events lost to lag, write the `EventsDropped` marker on recovery, then clear
- [x] Tests: a refused write files the fault and the next success marks the gap and clears it; an event whose app's sensitive values cannot be read counts as unrecorded; a deregistered app's events stay
- [x] `runtime/gc.rs`: delete by age, then by number, with `--gc-retain-events-secs` and `--gc-retain-events`; test each bound alone and both together
- [x] Confirm that recording events does not count as a configuration change and start `seedling-config` backups

## Checklist: event methods (daemon)

- [x] New `oi/handler/events.rs` with `/events/list` and `/events/filters`, registered in `oi/handler.rs`
- [x] Narrow by id, time, type, app and actor in the query, and match text on the masked event, in batches
- [x] Let `EventsDropped` markers through every filter but time and id
- [x] Tests: each filter and combinations, paging and `more`, limit clamping, refused parameters, a search for a sensitive value finding nothing
- [x] Fill a database with 500,000 generated events; measure its size, a text search with no match, and reconciler delay during that search. Adjust the default limit or batch size from the result

## Checklist: infrastructure status

- [x] Add the image reference to `ContainerState` and read it in `crates/linux/src/podman.rs`; update the stub
- [x] Make `seedling-licences` a normal dependency of `crates/core` (it is for tests only today) and take each component's name and version from `INFRASTRUCTURE`, with a helper that reads the version of an older image from its tag
- [x] Rework `get_infra_status` in `oi/handler/status.rs` to the specified shape, with `caddy_state` deciding which proxy instance is serving
- [x] Record the daemon's start as a wall-clock time beside `start_time` in `OiState`
- [x] `oi/web_listeners.rs` and `/server/web-listeners`: hold the version and start time with the addresses
- [x] `crates/web/src/daemon.rs`: send the version and start time with the listener report
- [x] Tests: one proxy running, both running, none running, an inspection failure giving `null`, NAT64 inactive, no web interface connected, two connected

## Checklist: web interface relay

- [x] Check that `event_id` passes through `crates/web/src/event_broker.rs` unchanged and that web session events carry none, with a test for each

## Checklist: CLI

- [x] `crates/ctl`: `events` keeps following the feed with no subcommand; add `events list` with its filters and `events filters`
- [x] `events list` says when the server has more events than it showed
- [x] `infra status` shows components and instances, with undetermined values named as such
- [x] Argument parsing and output tests

## Checklist: sidebar (console)

- [x] `src/lib/navigation.ts`: the sections, pages, paths and which detail routes belong to which page, as one table the sidebar, headings and tests read
- [x] Move the counts, peer elevation and document title out of `Navbar.tsx` into a hook
- [x] New `Sidebar.tsx`: sections that open and close, current page and section, counts that roll up, brand, host name, sessions button, "counts unavailable" and "Reconnecting…"
- [x] Safety mode band at the foot from `SafetyModeSwitcher.tsx`, with options opening upwards and the peer flag
- [x] Narrow screens: slim top bar with menu button, brand, fault count and safety mode, and the sidebar as a drawer that closes when a page is chosen
- [x] `ProtectedRoute.tsx`: lay out sidebar, shells, page; the page and shells take the full height now that the app bar is gone
- [x] Remove `Navbar.tsx` once its tests have moved to the new components
- [x] Tests: every page listed and reachable, detail routes marking their page, closing the current section, roll-up of counts, an unreadable count, the drawer

## Checklist: pages (console)

- [x] Headings to the sidebar's names on Images, Image registries, Ingresses, Faults, Auth, Metrics and TLS certificates
- [x] Move active sessions from `Apps.tsx` to the Auth page (`Keys.tsx`), with their tests
- [x] Split `Certificates.tsx` into TLS certificates, TLS settings (`/tls-settings`) and DNS providers (`/dns-providers`), sharing what they have in common
- [x] DNS providers says when a `*` policy was created and links to TLS certificates
- [x] Move event colours and summaries out of `EventsSidebar.tsx` into `lib/events.ts`, and give every event type in the spec a summary
- [x] Events page (`/events`): history joined to the feed by `event_id`, filters applied to both, Sessions off at first, gaps shown, loading older events
- [x] Take live events by subscription on that page. The shared buffer holds 200, so a burst could pass through it unseen
- [x] Infrastructure page (`/infrastructure`): component table with instances, log links, periodic refresh
- [x] Split `SEEDLING_GRAPHS` in `lib/metricGraphs.ts` so the proxy and DNS graphs show on Infrastructure and the rest on Metrics
- [x] Remove `EventsSidebar.tsx` and its open and width state in `SessionProvider.tsx`
- [x] Unit tests for each new or split page, including failed reads

## Checklist: browser tests

- [x] `navigation.spec.ts` through the sidebar, with the new pages
- [x] `events-sidebar.spec.ts` replaced by tests of the Events and Infrastructure pages
- [x] `sessions.spec.ts` on the Auth page
- [x] Safety mode tests against the band

## Checklist: docs and design

- [x] `docs/deploying.md`: the two mentions of the host page, and the event retention options beside the other `--gc-retain` ones
- [x] `docs/skill/debugging-runtime.md`: `events list` and `infra status`
- [x] Design system and page layout docs: sidebar in place of the app bar and events sidebar, tinted chrome, the safety mode band
- [x] Citations moved to the new spec sections (Navigation, Events page, Infrastructure, Auth)

## Checklist: before finishing

- [x] `cargo clippy`, `cargo fmt`, the Rust tests, the spec checks and the other `etc/ci` greps
- [x] Frontend type check, build, unit tests and browser tests
- [x] Compare each built page with its mockup, in light and dark, at desktop and narrow widths
