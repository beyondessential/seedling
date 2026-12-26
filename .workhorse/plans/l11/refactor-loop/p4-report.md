# Package 4 report: the CLI

Lines before and after are totals of the files a commit touched.

| entry | commit | before | after | net |
| --- | --- | --- | --- | --- |
| `send` and `status`, `request` takes `impl Serialize` | 9dd5c7dfe | 1095 | 1088 | -7 |
| `needs_yes` folds into `main` | 6341b9cc1 | 1504 | 1495 | -9 |
| `output.rs` for `UNDETERMINED`, `time` and `one_line` | 6a42e31fd | 2400 | 2410 | +10 |
| One `written()` test helper | 26688b0fe | 1459 | 1446 | -13 tests |
| `entry` in `show.rs`, and a test of a join's removed hosts | 6ffb25f83 | 669 | 679 | -7 product, +17 tests |

Product code is down 13 lines and tests are up 4.

`output.rs` costs lines.
It is kept because the time form and the word for an unknown fact are now each defined once, where each had been written three times, and because `events`, `infra` and `mesh` no longer take their escaper from the log streaming module.

The `entry` half of the `show.rs` entry is a closure inside `review`, which captures the node being removed. A free function with the same six inputs came out 11 lines longer than what it replaced.

## Left

- The host line in `joined` (the other half of the `show.rs` entry). A helper for the two loops added lines, with or without the heading in it.
- `ReplaceResult`, as the plan says.

## Surprises

- The new join case was run on the old code before the refactor.
- No test reads the refusal messages of `needs_yes`, since they end the process. They were checked by eye and are word for word as before.
- The JSON sent is unchanged: each struct that went through `params()` is now serialised inside `request`, and every call that sent `{}` still does.

## Bugs, left alone

- `crates/ctl/src/host.rs` (the check and fact tables) and the DNS names in `crates/ctl/src/canopy.rs` (`stays_published`) write server strings to the terminal without `one_line`.
