# Required parameters gate install and wait instead of fault

## Notes

- Awaiting a parameter has to be told apart from other script errors by the error's type, not by its message text. `Param::effective_value` raises a distinct error that carries the parameter name, but only when the parameter was declared required at the time of the call. `evaluate_script`'s caller classifies on that.
- Only a `NotInstalled` app treats awaiting as a non-fault. In any other install phase it stays a `script_error`, and reload keeps the previous definition as it does now.
- Existing databases can hold empty stored values. Add a new migration block that deletes them; never edit an old one.
- `default_value` after a read needs a per-evaluation record of which parameters have been read.
- The web console, CLI and client status displays need the `awaiting_params` status and the `awaiting_param` member of `/apps/show`.
- `docs/bsl-scripting.md`: declare parameters before reading any, and guards around required reads are no longer needed.

## Steps

- [ ] Distinct awaiting error from `value()`/`parsed()`; classify it at registration, reload, parameter change and load
- [ ] `script_error` neither filed nor kept while a `NotInstalled` app awaits
- [ ] `awaiting_params` status and `awaiting_param` in `/apps/show`; Canopy mapping to `skipped`
- [ ] Install refuses with `validation_failed` naming required parameters without a value
- [ ] Validation rejects required parameters without a value on an installed app; `/apps/plan` rejections
- [ ] Empty string unsets in `/apps/params/set` and `/apps/update`; migration dropping stored empty values
- [ ] `default_value` throws after a read it would change
- [ ] Provisional declarations: an app whose current definition never evaluated successfully reports, validates and install-checks against the parameters declared before the stop; no secret-storage migration from them
- [ ] Update: accept an awaiting definition on a `NotInstalled` app; otherwise reject the awaited parameter with `validation_failed` (update, params/set, plan)
- [ ] `/apps/plan` and template preview report `awaiting_param`; image discovery rejects an awaiting definition naming the parameter
- [ ] Clear `script_error` on the move to `NotInstalled` when the latest evaluation awaits; seed rotation files none for an awaiting `NotInstalled` app
- [ ] Probe treats a supplied empty string as no value
- [ ] Console names the awaited parameter and offers to set it; CLI and docs
