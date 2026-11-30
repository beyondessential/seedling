# Enrol Seedling with Canopy: test cases

Scenarios that show the host enrols, holds and moves its Canopy registration, makes every Canopy request over its own connection, and faults when not enrolled or out of contact.

## Registration storage

- [x] An enrolled registration survives a restart, and the device key is not readable from the database without the secret key (verifies spec: CNPY#registration-storage)
- [x] A registration row that cannot be read, or whose device key cannot be decrypted, makes no Canopy request, holds `canopy_registration_unreadable`, and leaves `canopy_not_enrolled` and `canopy_unreachable` as they were (verifies spec: CNPY#unreadable-registration)
- [x] While the registration is unreadable, `/canopy/status` and `/canopy/export` answer `internal`, and enrolment, import and unenrolment still succeed and replace or discard it (verifies spec: CNPM#refusals)

## Registration changes

- [x] Two changes requested together run one after the other in the order asked, each deciding its refusal when it runs (verifies spec: CNPY#registration-changes)
- [x] A deregistration cancels a Canopy request in flight, and an answer arriving afterwards changes nothing (verifies spec: CNPY#deregistration)
- [x] A deregistration discards the last contact and the latest report outcome, and clears `canopy_report_failed` and `canopy_unreachable`, all in one transaction (verifies spec: CNPY#deregistration)
- [x] A stop between a change's writes leaves either the state before it or the state after it (verifies spec: CNPY#registration-changes)

## Enrolment

- [x] A valid ticket and passphrase enrol the host; the status shows the server and device identifiers, and `CanopyEnrolled` is emitted with `via` "enrol" (verifies spec: CNPM#enrolling)
- [ ] A wrong passphrase, a non-base64 or non-ticket string, a wrong `v`, a missing or empty member, a non-UUID `server_id` and a non-https `api_url` are each refused with `requirements_invalid` and no request to Canopy (verifies spec: CNPY#enrolment)
- [ ] Leading and trailing whitespace around a ticket is ignored (verifies spec: CNPY#enrolment)
- [x] Canopy refusing the claim gives `canopy_refused` carrying its problem-details title and detail, and leaves any held registration unchanged (verifies spec: CNPM#enrolling)
- [ ] `channel_binding_required` true is treated as a refusal (verifies spec: CNPY#enrolment-exchange)
- [x] An unreachable Canopy, or an exchange running past 60 seconds, gives `canopy_unreachable` and leaves any held registration unchanged (verifies spec: CNPY#enrolment)
- [x] Enrolling over an enrolled host replaces the registration and the old one's requests are cancelled (verifies spec: CNPY#registration-changes)

## Unenrolment, export and import

- [x] Unenrolling discards the registration without contacting Canopy and emits `CanopyUnenrolled`; unenrolling a host that is not enrolled is refused with `not_enrolled` (verifies spec: CNPM#unenrolling)
- [x] Export gives an export and a fresh passphrase, leaves the host enrolled, and emits `CanopyExported`; exporting while not enrolled is refused with `not_enrolled` (verifies spec: CNPM#exporting)
- [x] An export from one Seedling host imports on another, which then reports as the same server (verifies spec: CNPY#import)
- [x] An export made by `bestool canopy export` imports into Seedling, and a Seedling export imports into bestool (verifies spec: CNPY#export)
- [x] Import refuses a wrong passphrase, a non-export string, a wrong `v`, a missing or empty member, a device key that is not ECDSA P-256 and a non-https `api_url`, each with `requirements_invalid` (verifies spec: CNPY#import)
- [x] Import makes no request to Canopy and emits `CanopyEnrolled` with `via` "import" (verifies spec: CNPM#importing)

## Connection

- [x] No Canopy request leaves the host while it is not enrolled; each fails at once (verifies spec: CNPY#connection)
- [ ] Requests present a device certificate for the registration's key, and Canopy accepts them as the registration's device (verifies spec: CNPY#connection)
- [ ] On a host on Canopy's tailnet, requests go over the tailnet, and fall back to the API address when Canopy refuses the tailnet identity (verifies spec: CNPY#connection)
- [ ] A Canopy server certificate that does not validate fails the request (verifies spec: CNPY#connection)

## Faults

- [x] While not enrolled, each app relying on Canopy holds `canopy_not_enrolled`, which clears on enrolment and is filed again on unenrolment (verifies spec: CNPY#not-enrolled-fault)
- [x] With no contact for 15 minutes after the last contact, `canopy_unreachable` is filed naming when Canopy was last contacted (verifies spec: CNPY#unreachable-fault)
- [x] The 15 minutes also run from the runtime's start and from the last registration, whichever is latest, and a clock step does not shorten them (verifies spec: CNPY#unreachable-fault)
- [x] `canopy_unreachable` survives a restart, and clears on the next contact (verifies spec: CNPY#unreachable-fault)
- [x] An error answer from Canopy counts as contact (verifies spec: CNPY#contact)
- [x] `canopy_unreachable` and `canopy_report_failed` are left out of the `health/faults` check and the active fault count, and touch no app's status (verifies spec: CNR#machine-checks)

## Reporting and certificates

- [x] Status reports go to the registration's server identifier while enrolled, and none are attempted while not enrolled (verifies spec: CNR#report-schedule)
- [x] The latest report outcome survives a restart and shows in `/canopy/status` (verifies spec: CNR#report-outcome)
- [x] A hostname whose chain starts with Canopy falls through while the host is not enrolled (verifies spec: CHAIN)
- [x] Deregistration discards open Canopy orders, refusals, failed orders and rejected CSRs, closing each open order's attempt-log entry as a failure, and keeps keys and stored certificates (verifies spec: TCAN#registration-changes)

## CLI

- [x] `canopy enrol` and `canopy import` read the ticket or export from standard input when no argument is given (verifies spec: CLI#canopy)
- [x] `-P` with a file trims the passphrase; `--insecure-passphrase` is taken as given; giving both is refused; giving neither with no terminal fails saying how to give it (verifies spec: CLI#canopy)
- [x] Over an enrolled host, `canopy enrol` and `canopy import` without `--yes` send nothing and name the server that would be replaced (verifies spec: CLI#canopy)
- [x] `canopy unenrol` without `--yes` sends nothing and says what unenrolling does (verifies spec: CLI#canopy)
- [x] `canopy export` writes only the export to standard output and the passphrase to standard error (verifies spec: CLI#canopy)

## Web interface

- [x] The Canopy view shows the enrolment, the latest report and the apps relying on Canopy, enrolled and not (verifies spec: UI#canopy)
- [x] Enrol and import are offered in write mode on a host that is not enrolled, and over an enrolled host only in dangerous mode with a confirmation naming the server replaced (verifies spec: UI#canopy)
- [x] Unenrol and export are offered only in dangerous mode (verifies spec: UI#canopy)
- [x] The export passphrase is gone once the operator leaves the view (verifies spec: UI#canopy)
- [x] The web server forwards the Canopy methods like any other (verifies spec: UI)
