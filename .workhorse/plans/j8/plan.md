# Record and graph metrics

## Notes

- Storage-pressure pruning is not specced yet, but may come later: under disk pressure the store could drop series no live app owns, or coarse tiers, ahead of anything else. Once metrics are pushed to Canopy, local retention past the first week matters less, which makes pruning cheaper to add.
- The metrics store is a database file of its own beside the runtime's, so sampling writes never contend with the runtime's and the main database stays small (from E5's working doc).
