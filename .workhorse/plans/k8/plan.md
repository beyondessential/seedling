# Back up Seedling's own state

## Tech notes

- **Reuse bestool's library crates wherever they already do the job.** `bestool-canopy` for the backup endpoints' typed client and target handling, over the connection Seedling already holds. `bestool-kopia` for building kopia commands, the S3 environment, the loopback re-signing proxy that refreshes short-lived credentials, progress-line parsing, cache limits and cache sweeping, and snapshot output parsing.
- **Not in a library yet:** bestool's run driver (repository connect with the `canopy` user and server-id host, the `canopy-*` tags, the progress reporter task and report assembly) lives in the `bestool` binary crate, under `actions/canopy/backup`.
