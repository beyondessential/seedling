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
- A failed write leaves an `EventsDropped` marker in the history and files `event_history_unavailable`.
- Stored events are bounded by age and by number. 500,000 is an estimate, about 200 MB at an assumed 400 bytes an event; check it against real events during the build.
- CLI: `events` alone keeps following the feed; `events list` and `events filters` are new.

## Infrastructure

- `/infra/status` reports only whether each component is running. Software, version, instance and start time are new, and need to reach the CLI too.
- `/infra/status` changes shape: each member becomes an object with its instances, so the CLI and console change with it.
- The daemon knows of the web interface only through `/server/web-listeners`, which gains the web interface's version and start time.
- Only the proxy runs two instances at once, during an upgrade. The resolver stops the old instance before starting the new one.
- The NAT64 translator's image is pinned by digest, so it has no version to show unless the image or the pin supplies one.
- The proxy and DNS graphs move here from the Metrics page. Their metrics are already sampled.

## TLS pages

- Adding the first DNS provider can create a `*` policy, which is then on another page (TLS certificates). The DNS providers page says so when it happens.

## Split off

- J11: one Logs page across every app and component, in the Logs section.
