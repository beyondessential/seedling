# Required parameters and awaiting a parameter

## Evaluation

- [x] Read a required parameter with no value: the evaluation awaits it, and with a value it evaluates (verifies spec: PARAM#awaiting-a-parameter)
- [x] An awaiting evaluation keeps the declarations made before the stop, and none after (verifies spec: PARAM#provisional-declarations)
- [x] Read an optional parameter with no value or default: a script error, not awaiting (verifies spec: PARAM#awaiting-a-parameter)
- [x] Mark a parameter required only after reading it: the read does not await (verifies spec: PARAM#awaiting-a-parameter)
- [x] Catch the throw and complete, or fail with another error: neither awaits (verifies spec: PARAM#awaiting-a-parameter)
- [x] Read inside a function, and through `parsed()`: both await (verifies spec: PARAM#awaiting-a-parameter)
- [x] An empty stored value reads as unset, and the default applies (verifies spec: PRM#parameter-storage)
- [x] Change a default after reading the parameter, with and without a stored value: throws; restating the same default does not (verifies spec: PARAM#schema)

## Registration, status and install

- [x] Register a definition awaiting a parameter: no fault, status `awaiting_params`, `/apps/show` names the parameter and lists the parameters declared before the stop (verifies spec: APPS#status-derivation)
- [x] Install while a required parameter has no value: refused with `validation_failed` naming it; set it and install succeeds (verifies spec: ACI#install)
- [x] Install with a required parameter the definition never reads: refused for it, but not for a required parameter with a default (verifies spec: ACI#install)
- [x] Unset the awaited parameter after a good evaluation: the app awaits again and keeps the last good parameters (verifies spec: PARAM#provisional-declarations)
- [ ] Uninstall an installed app whose definition awaits a parameter after a host constant changes: its `script_error` fault clears once it is not installed (verifies spec: PARAM#awaiting-a-parameter)
- [ ] Rotate the seed of a not-installed app awaiting a parameter: no `script_error` fault is filed (verifies spec: CTL#seed-rotation)
- [ ] Restart the daemon with a not-installed app awaiting a parameter: no `script_error` fault after load (verifies spec: APPS#persistence)

## Validation, update and plan

- [x] Unset a required parameter of an installed app, with `null` and with `""`: refused with `validation_failed` (verifies spec: PRM#validation)
- [x] Unset a required parameter of a not-installed app: accepted (verifies spec: PRM#validation)
- [x] Set a parameter to `""`: it is unset and the default applies; again is a no-op (verifies spec: PRM#parameter-storage)
- [x] Set one required parameter of a new app reading two, with a value its kind refuses: refused by the provisional declarations' kind (verifies spec: PRM#validation)
- [x] Set a secret parameter of an app whose provisional declarations leave it undeclared: its value stays in secret storage (verifies spec: PARAM#provisional-declarations)
- [x] Update a not-installed app to a definition awaiting a parameter: accepted, status `awaiting_params` (verifies spec: APPS#update)
- [x] Update an installed app to a definition reading a new required parameter: refused with `validation_failed` naming it (verifies spec: APPS#update)
- [x] Plan an app awaiting a parameter: `awaiting_param` names it, no errors; with the value proposed it is null (verifies spec: PRM#change-planning)
- [x] Plan unsetting a required parameter of an installed app: `awaiting_param` and a rejection name it (verifies spec: PRM#change-planning)

## Templates, images, CLI and console

- [x] Preview a template that reads a required parameter: `awaiting_param` names it, `script_error` is null, and only earlier parameters are listed (verifies spec: TPL#preview)
- [x] Discover images for an app whose definition has never evaluated: `script_error` naming the parameter (verifies spec: IMGM#image-discovery)
- [x] `definitions check` of a definition reading a required parameter with no sample value: a `script` error naming it (verifies spec: CLI#definition-checks)
- [x] Console app view of an app awaiting a parameter: names it, offers to set it, and offers deregister (verifies spec: UI#app-status)
- [ ] Create an app in the console from a definition that reads a required parameter: the review shows the parameter it needs and allows creating
