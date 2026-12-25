# Sidebar, event history and infrastructure: test cases

## Navigation (UI)

- [x] Every page is in the sidebar, has a route, and is titled as the sidebar names it
- [x] The section the operator is in is open, stays closed once they close it, and opens again on arriving back in it
- [x] A detail view marks the page it was reached from, and its section
- [x] Fault and held volume counts show on their pages, and on a closed section's heading
- [x] A count that cannot be read is flagged, never shown as none
- [x] On a narrow screen the pages are reached from a drawer, which closes once one is chosen
- [x] The safety mode band changes mode, counts down, asks before dangerous mode, and flags another session's mode

## Event history (HIST, EVT)

- [x] Event identifiers increase across threads, across a restart, and when the clock goes back
- [x] A refused write files `event_history_unavailable`, and the next success marks the gap and clears the fault
- [x] An event whose app's sensitive values cannot be read counts as unrecorded
- [x] Events are deleted by age and by number, each bound alone and both together
- [x] A deregistered app's events are kept and can still be filtered by
- [x] Each filter narrows the list alone and with the others, and a gap passes all but time and identifier
- [x] Paging reaches the oldest event, and `more` says whether there is anything left
- [x] A sensitive value is masked in the list, and searching for it finds nothing
- [x] The web interface relays an event's identifier unchanged, and gives its own events none

## Events page (UI)

- [x] An event made in another tab appears without a reload, and is listed once after a reload
- [x] Filters apply to the history and to arriving events alike
- [x] Every kind but Sessions is shown at first
- [x] A gap in the feed is marked until the history has been read afresh
- [x] Older events held stay in the list when a break is mended, and are dropped when events between are still missing
- [x] An unreadable history shows its error, not an empty list
- [x] Every event type in the interface spec has a kind

## Infrastructure (STS, UI)

- [x] Each component is given with its state, software, version, image and instances
- [x] Two proxy instances are an upgrade, with the serving one marked
- [x] A component that cannot be inspected is undetermined, never stopped
- [x] Several connections from one web interface are one instance, and two web interfaces are two
- [x] The page shows undetermined values as unknown, and leads to each component's logs
- [x] The page refreshes while it is open

## Moved pages (UI)

- [x] Auth lists keys, web sessions, operators, shells and forwards, and stops a shell only in dangerous mode
- [x] TLS settings and DNS providers each show their own data and errors
- [x] Adding the first DNS provider says that a `*` policy was made, and leads to it

## CLI

- [x] `events` follows the feed, `events list` takes each filter and says when there are more, `events filters` lists what to narrow by
- [x] `infra status` shows each component and instance, and names what is undetermined
