# Back up Seedling's own state

## Tech notes

- **Reuse bestool's library crates wherever they already do the job.** `bestool-canopy` for the backup endpoints' typed client and target handling, over the connection Seedling already holds. `bestool-kopia` for building kopia commands, the S3 environment, the loopback re-signing proxy that refreshes short-lived credentials, progress-line parsing, cache limits and cache sweeping, and snapshot output parsing.
- **The run driver moves into a bestool library first.** bestool's run driver (repository connect with the `canopy` user and server-id host, the `canopy-*` tags, the progress reporter task and report assembly) lives in the `bestool` binary crate, under `actions/canopy/backup`. A bestool card lifts it into `bestool-kopia` or `bestool-canopy`; this card depends on that release and drives runs through it rather than reimplementing it.
- **No Canopy change needed.** Seedling's host report goes out under the `alertd` source, which is the source Canopy returns `backup_now` to, and capability registration carries no source. Canopy Q5 (per-source backup ownership) was cancelled.
- **kopia on the host:** backups only run while enrolled, an optional facility, so the deb recommends kopia under the existing package-relations rule in the Debian packaging spec rather than depending on it. A missing binary fails the run with `backup_failed`.
- **Web:** the backups page G5 removed comes back at `/backups`, rewritten around the own backup types and the new status method.
