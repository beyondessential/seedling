# Tamanu health on Seedling

Pods report checks to the metadata endpoint, resources declare Canopy applications of their own, and Seedling grades each application and forwards reported checks to Canopy under their source. The steps run from BSL, through recording and grading, to the endpoint, the reports, and the operator surfaces.

## Tech notes

### Where the Tamanu checks run

Tamanu's checks run inside the Tamanu app, not in Seedling.
The Tamanu definition fetches bestool and keeps it updated itself (a scheduled job, or a self-updating copy in a small volume), and runs alertd in a limited configuration from a pod that declares `pod.reports_checks()`.
Seedling's share is generic: the `PUT /checks` route on the metadata endpoint, resource-level Canopy types, per-application grading, and forwarding reported checks to Canopy under their source.

### bestool's side

The limited alertd configuration is bestool work, on card G9.
It is described by a rule rather than a list of checks, since bestool adds checks often:

- it runs application checks only, for any application type it knows, and posts them to `localmeta` under the `alertd` source with type-qualified names;
- it leaves out checks of what Seedling runs or reports itself: the host, the containers and their versions, ingress, certificates and resource use. Seedling's own reports are the reference for what that covers (the Canopy reporting spec and the host checks spec), not an enumeration kept here;
- what it sends beyond that is filtered by Seedling: checks for types the app does not declare are set aside and named in the answer, so the same configuration runs on any host.

### Storage

- New migrations only, added after the last one in `crates/core/src/runtime/db.rs`; `canopy_apps` stays as it is, and its `last_grade` moves into the new per-application table by copying, not by editing the shipped migration.
- Writes to the new tables use `ON CONFLICT ... DO UPDATE` naming their own columns.
- The recorded applications and the check reports are both crash-recovery state: each gets a test that drops in-memory state between the write and the read.

## Checklist

### Before starting

- [ ] Run `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh` and `etc/ci/check-spec-citations.sh`, and fix anything outstanding

### BSL declarations

- [ ] `defs/app.rs`: refuse `seedling` in `app.canopy_type`, with the type form check shared by every caller
- [ ] Add a `canopy_type` builder beside `description` on every resource type (`defs/deployment.rs`, `defs/job.rs`, `defs/ingress.rs`, `defs/volume.rs` including external volumes, and services and external services), stored on the resource's def, throwing in the action context
- [ ] `collection.canopy_type` on the collection type, applying to the resources held at the call, throwing in the action context
- [ ] Post-evaluation check failing a definition where a resource declares a Canopy type and the app declares none, beside the `canopy_oidc` check in `defs/pod.rs`
- [ ] `pod.reports_checks()` on the pod def, with the same evaluation failure and action-context throw as `canopy_oidc` (reuse `ensure_canopy_type_in_action`)
- [ ] An `AppDef` method giving the app's Canopy applications (own type first, the rest by type) and the application each resource belongs to
- [ ] BSL tests in `crates/core/src/tests/` for each throw and evaluation failure
- [ ] `docs/bsl-scripting.md`: resource and collection `canopy_type`, and `pod.reports_checks()`

### Recording Canopy applications

- [ ] Migration: a per-application table (app, type, last grade) and the resource-to-application mapping, seeded from `canopy_apps`
- [ ] `runtime/canopy/store.rs`: replace `sync_app_type` with syncing the app's applications from each successful evaluation (the call in `oi/handler/apps.rs` and the load path), keeping them while the definition fails to evaluate
- [ ] Discard an application's held grade when it stops being one of the app's, and every grade of the app when it becomes `not_installed`

### Per-application grading

- [ ] `runtime/apps/status.rs`: derive a status over one application's resources and faults (faults on its resources; for the app's own application also faults on no resource, gates, actions and shells), leaving app status as it is
- [ ] `runtime/canopy/applications.rs`: report each application, keyed by app name or `<app>/<type>`, graded and held per application
- [ ] Tests in `runtime/canopy/applications/tests.rs` for keying, per-application grading, operating carry-over and discarded grades

### Check reports at the metadata endpoint

- [ ] Migration: a check reports table (app, pod type, pod name or anonymous identity, accepted at, valid for, checks)
- [ ] `runtime/metadata/check_reports.rs` with the `PUT /checks` route in `runtime/metadata.rs` and its problem types in `runtime/metadata/problem.rs`, checking the refusals in order
- [ ] Strict deserialisation of a report with no coercion: the CNR check shape plus `source`, type-qualified names, at most 1000 instances, instance keys of 1 to 256 characters, instance members `result` and `detail` only, no duplicate source and name
- [ ] Set aside `seedling`, `canopy` and `manual` sources and undeclared types, answering with `set_aside`
- [ ] Holding rule (unexpired report of a pod that declares check reports) for the 409, and the bound on distinct sources per app
- [ ] Record before answering; refuse with `check-reports-unreadable` or `check-report-unrecorded` when state cannot be read or written
- [ ] `runtime/metadata/callers.rs` and the shell registry: carry `reports_checks` in the governing declaration beside `canopy_oidc`; volume shells declare neither
- [ ] Discard an app's reports at `not_installed` and deregistration, and an undeclared pod's report once expired
- [ ] Tests beside `runtime/metadata/identity_tokens/tests.rs` for each refusal, set-aside, takeover and the restart case

### Sending reported checks to Canopy

- [ ] `runtime/canopy.rs`: the host payload carries `applications` for every application of every app relying on Canopy, with its `alertd` checks or an empty `health`
- [ ] Expired checks sent as `broken` with their own detail and the runtime's `reason`; the newest report wins where two name one check; undeclared types never sent
- [ ] Source reports: `ReportKind` gains a source variant with subject `source/<name>`, sent only for sources of checks sent, outcomes recorded per source, and `canopy_report_failed` cleared once a source's report is no longer due
- [ ] Unreadable reports: host report without `applications`, no source reports, and a `check_reports_unreadable` fault filed through the fault store and logged
- [ ] Tests in `runtime/canopy.rs` beside the existing host report tests

### Operator interface, CLI and console

- [ ] `crates/protocol`: `canopy_applications` on app list and show, `canopy_type` on resources, the `/apps/checks` response, and Canopy status `last_reports.sources` and application keys
- [ ] `oi/handler/apps.rs`: the new members and the `/apps/checks` handler, registered in `oi/handler.rs`
- [ ] `oi/handler/canopy.rs`: source report outcomes and every application with its key
- [ ] `crates/ctl/src/apps.rs`: `apps checks <app>`; `crates/ctl/src/canopy.rs`: source reports and applications in `canopy status`
- [ ] `routes/Apps.tsx`: each app's application types beneath it, coloured by status, linking to the filtered detail view
- [ ] `routes/AppDetail.tsx`: Canopy application filter (preselected from the link), resource types beside resources, and the reported checks section with reporters
- [ ] `routes/Canopy.tsx`: source report outcomes and every application
- [ ] Frontend types in `lib/types.ts` and tests beside each route

### Finishing

- [ ] `cargo clippy`, `cargo fmt`, the spec scripts, and the frontend tests and lint

