# Back up journal logs through Canopy

## Notes

- The daemon and web interface gain `SEEDLING_INFRA` (`daemon`, `web`) on their journal entries through the packaged units' journal extra fields, which also covers what they print to standard output. The same change widens `/logs/stream`'s `infra` to `daemon` and `web`, so `seedling-ctl` and the web console's log viewer accept them too, and the docs in `docs/` follow.
- The existing `seedling-logs` run's source moves under `audit/` in a staged tree beside `FORMAT` and `journal/`; the audit log tests citing `BKP#log-contents` move to `BKP#audit-log-files`.
- Journal staging is a long-lived follower, separate from backup runs, with its position recorded durably in step with the staged files so a crash between the two neither duplicates nor drops an entry.
