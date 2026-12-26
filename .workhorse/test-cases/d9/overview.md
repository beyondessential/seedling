# Back up apps through Canopy: test cases

Scenarios an automated test covers. What needs a real Canopy, a btrfs host or a killed daemon is in the card's manual test cases.

## Declaring a backup

- [x] A backup covers each volume it is given once, whether an app volume or an external one, and calls with the same type give the same backup (verifies spec: BKD)
- [x] A malformed type, an own type and `postgres` throw (verifies spec: BKD)
- [x] A tmpfs volume is refused, whether it is put on tmpfs before or after it is added (verifies spec: BKD)
- [x] A backup covering no volume fails the evaluation, naming its type (verifies spec: BKD)
- [x] Declaring a backup or adding a volume to one in an action throws (verifies spec: BKD)

## Which backups the host has

- [x] Only an installed app's declarations are app backups (verifies spec: BKP)
- [x] A new definition replaces what the last one declared, and one that does not evaluate leaves it as it was
- [x] App backups are registered with their app as instance, and again when they change (verifies spec: BKP)
- [x] A new registration is registered under at once, whatever pause its predecessor's failures had earned (verifies spec: BKP)
- [x] Nothing is registered or cleared while the app backups cannot be read (verifies spec: BKP)
- [x] What was recorded of the own types before the upgrade is kept by the migration

## Starting and running

- [x] Canopy starts the app backup it names and no other, and a source named only in `backup_now` is not run (verifies spec: BKP)
- [x] An operator's run is refused for an app that is not registered and for a type that is not one of its app backups (verifies spec: BKPM)
- [x] Two apps' backups of one type are in progress at once, the second waiting its turn, and one's back-off does not hold the other (verifies spec: BKP)
- [x] The host carries out one run at a time, in the order they were started, and fetches nothing for a run before its turn (verifies spec: BKP)
- [x] A run whose report is slow to send does not hold up the next (verifies spec: BKP)
- [x] A run waiting its turn is cancelled when the registration is discarded, and gives its place up (verifies spec: BKP)
- [x] A run whose upload gets no further for an hour fails, whether kopia prints nothing or the same line over and over, is reported, and lets the next have its turn (verifies spec: BKP)
- [x] An upload that gets on by any count within each hour is not stalled, however slowly (verifies spec: BKP)
- [x] An app backup's back-off survives a restart (verifies spec: BKP)
- [x] Snapshottable volumes are read from snapshots taken when the run froze them (verifies spec: BKP)
- [x] Volumes that cannot be snapshotted are read live, with no snapshot moment (verifies spec: BKP)
- [x] An unmapped volume, a bind site volume and a volume with nothing on disk each fail the run, naming the volume (verifies spec: BKP)

## Clearing up

- [x] The views of a run go however it ends, before its source is given back (verifies spec: BKP)
- [x] Views left by a killed daemon are removed at the next start without touching the volumes (verifies spec: BKP)
- [x] A view that cannot be taken away files `backup_view_left` for its app backup, and is tried again at a doubling wait up to an hour until it is gone, enrolled or not (verifies spec: BKP, FLT)
- [x] It is not tried again during a run of the same app backup, and a run started during a try waits for it (verifies spec: BKP)
- [x] A restart tries again, and clears the fault of views that are gone, with the whole staging folder or not, and of no others (verifies spec: BKP, FLT)
- [x] `backup_view_left` carries the latest failure when a try fails otherwise than the last did (verifies spec: FLT)
- [x] A live view on Linux can be read and not written, and removing it leaves the volume's files
- [x] Removing a view that still has something in it fails and deletes nothing

## Outcomes

- [x] A failure files `backup_failed` against the app, and a success clears it (verifies spec: BKP)
- [x] The fault clears when the app backup is gone or the host is unenrolled (verifies spec: FLT)
- [x] A run whose app is uninstalled ends and is reported, and files no fault (verifies spec: BKP)
- [x] A run that ends after its app is deregistered records nothing on the next app of that name (verifies spec: BKP)
- [x] Past 100 reports waiting to be sent, a backup source drops its own oldest and no other source's (verifies spec: BKP)
- [x] A run whose app is deregistered while it waits fails at its turn with nothing fetched, is reported, and leaves nothing on an app registered under the name since (verifies spec: BKP)
- [x] A waiting run fails where its app's registration cannot be read, and goes on where the app is only uninstalled or no longer declares the backup (verifies spec: BKP)
- [x] A run covers the volumes declared when it started (verifies spec: BKP)
- [x] An app declaring a backup holds one `canopy_not_enrolled` fault while the host is not enrolled, whether or not it relies on Canopy (verifies spec: CNPY)

## What an operator sees

- [x] The status lists app backups by app and then type (verifies spec: BKPM)
- [x] The status says whether a run in progress is waiting its turn, and the Backups page shows it as waiting for another backup (verifies spec: BKPM, UI)
- [x] A waiting run names the backup being carried out, also once its app is uninstalled, and never one that has ended and is only sending its report (verifies spec: BKPM)
- [x] A run that waited its turn is timed from when the turn came, in the status, in what is recorded and in its duration metric (verifies spec: BKPM, MTR)
- [x] Run events and metrics carry the app as their instance, and figures go with the app backup (verifies spec: EVT, MTR)
- [x] `backups run --app` takes an app name (verifies spec: CLI)
- [x] The Backups page shows a panel for each app backup, runs the one picked, and follows the upload of one in progress (verifies spec: UI)
