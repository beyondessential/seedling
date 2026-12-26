# Round 2 report

Lines are those a commit takes out and puts in, as `git log --numstat` counts them.

| entry | commit | out | in | net product | net tests |
| --- | --- | --- | --- | --- | --- |
| One pass for devices in `Statements::view` | 7d8e54832 | 33 | 16 | -17 | |
| Tests of odd certificate extensions and of a long key length on a stream, passed before the change | 3e01d3f87 | 0 | 51 | | +51 |
| `encode_passed` taking bytes, used by `decode_passed`, certificates, the fuzz target and tests | 6b305bbe3 | 57 | 29 | -17 | -11 |
| `SecretId` made by `id!` | a87ce47bc | 26 | 11 | -15 | |
| `Statement::sign` through `sign_body` | f9f46f179 | 8 | 2 | -6 | |
| `Set` with its own numbers, and the mesh port as a comparison | ed5af8ea9 | 17 | 8 | -9 | |
| The defaults of an invite given once | 855a83183 | 12 | 2 | -10 | |
| `request` folded into `ask_for` | f68713bc1 | 17 | 9 | -8 | |
| One reader of rows in the mesh store, and a test of `departing` | 99fb0893d | 103 | 90 | -27 | +14 |
| Five misleading comments or names | 57bd73656 | 16 | 14 | -2 | |
| Test fixtures | 90bd8ce45 | 70 | 23 | | -47 |
| The console's shared dialog hook and a refusal | 7b96a0d05 | 0 | 17 | | +17 |

Product code is down 111 lines, and tests and fuzzing are up 24.
Every entry marked Do is in, and none was reverted.

## Checks

- `/tmp/l11-tests.py` for the five crates, clippy over the workspace, `cargo fmt --check`, the spec style and citation checks and `tsc` all pass. The checks for coerced definitions, `INSERT OR REPLACE` and unidirectional streams pass too.
- The randomised model test passes on the one device pass, as does the test of a node given two types.
- The old and new readers of a passed statement, and of a certificate's extension, were compared on four million made up and altered items in a test that was not kept. They agreed on every one, and took 1.4 million as statements and 0.8 million as extensions.
- `fuzzing.rs` was compiled with `cfg(fuzzing)`. The fuzzer itself was not run.
- `two_processes.rs` ran here, and was not skipped.
- The console test fails with `clearError()` taken out of `open`, and also with the check for a refused answer taken out of `run`.

## Notes

- Certificates still ask for the whole extension to be in deterministic encoding, since `decode_passed` looks at no more than the head and the key.
- In the store, `reports`, `departing` and `shared` take all of a row's columns before making sense of any, as they did. A row with two faults therefore still names the same one, which the surveys expected to change.
- `departing` was read with a row in it only by `two_processes.rs`, which is skipped where namespaces are not allowed, so it has a test in the store's own.
- `SecretId` now has a text form, `Display` and `FromStr`, that nothing uses. The table in MWIR#keys-and-identifiers says it has none. Taking that away would mean a second form of the macro.

## Bugs

None found.
