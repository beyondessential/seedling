# Packages 4 and 5 review: `ecd8c3f60..cc4b4d36f`

Read through git only; nothing was built or run.
Only `crates/ctl` and `crates/web/frontend` were compared, with the rest of the tree read where they depend on it.
`c95c3fdbe`, which forgets a cancelled ticket, landed after the end commit and was not reviewed.

No behaviour that can be observed was found to have changed.
Critical 0, suggestion 1, nit 4.

## Suggestion

### 1. No committed test holds what `useDialogAction` promises about a refusal

`hooks/useDialogAction.ts` now decides, for four places, that a refused request leaves its dialog open with the error and that the error is gone at the next opening.
Two changes to it would pass every test in the tree:

- Take `clearError()` out of `open`. Discard is refused, the operator cancels and presses Discard again, and the old refusal is shown before anything is sent.
- Take the `if (result === null) return null` out of `run`. A refused "Drop" would close its dialog, and the operator would never see the refusal.

The only refusal in `Mesh.test.tsx` (line 378) is of `/mesh/removals/add`, whose dialog does not use the hook, and `Infrastructure.test.tsx` has none.
The author did check this, in the temporary test of 100 states, but that was not committed.
The brief asks for the smallest test that would catch the regression.
One would do here: refuse `/mesh/leave`, see the error in the open dialog, cancel, open it again and see no error.

## Nits

### 1. The type of a dormant node is untested, and is now one line in a shared function

The dormant table says "host signer" where the others say "signer". That difference used to be a table of its own, and is now `if (node.dormant)` in `typeIn` (`NodeTables.tsx`).
Deleting that line passes every test, since the test of the dormant table reads only "60d ago".
Checking for "host signer" in that table would hold it. The "never" of a dormant node that was never heard from is untested as well.

### 2. `open` is a function in one hook and a boolean in the other

`useDialogAction` returns `open(next)`, with `on` for what is open. `useJoin`, one commit apart and on the same page, returns `open` as a boolean, with `start` to open it.
`HostPanel` also had `open` as its state before, so `on === "leave"` is a new word for the same thing.
Naming the hook's function `show`, or the state in `useJoin` `isOpen`, would mend it.

### 3. Whether the mesh process is outdated has lost its name

In `Infrastructure.tsx`, `outdated !== null` became `mesh?.replacing ? ... : undefined`, inside a spread of `id === "mesh" && {...}`.
A reader has to work out that a sentence for the dialog being there is what makes the button show, and that spreading `false` gives no props.
Every case comes out the same, as below. The doc of `meshNote` helps, but its one sentence covers three cases.

### 4. `RouteCell` is no longer only about the route

For a dormant node it now writes when the node was last heard from, under a column headed "Last heard from".
The doc says so and the name does not. `ReachedCell` would match the `reached` heading it goes with.

## The differences the reports list

| difference | judgement |
| --- | --- |
| Titles of the page's tables in a flex row | No effect. The margin under the title moved to its row, and there is no action beside it |
| `width: auto` on the removal dialog's last column | That is the initial value |
| `padding-top: 0` on the removal dialog's content | The box had none before |
| Order of the styles in the caption under a node's name | The keys do not overlap |
| `StoppedMesh` leaves out the description | True of the old page too, which never showed it. The doc says it is sent |
| The error is cleared on opening and not on closing | True of all four places before |
| Ticket kept when the join dialog is cancelled | Was so before: `onClose` only closed. Fixed since, by `c95c3fdbe` |
| Refusal messages "word for word as before" | Holds, see below |
| JSON sent is unchanged | Holds, see below |
| `host.rs` writes server strings without `one_line` | True, and untouched by these commits |
| Net lines | The console's -97 matches the diff |

## What was tried

### CLI

- **Requests.** Every call in `mesh.rs`, `postgres.rs`, `canopy.rs`, `backups.rs`, `infra.rs`, `events.rs`, `metrics.rs`, `tls.rs` and `volumes.rs` sends an object, `{}` where there is nothing to say. No call sends null params. The nulls that remain are members, such as `base_image` and `description`.
- `request` turns a `Value` into the same `Value`, in the same member order. Structs go through the same `to_value` with the same error text. `RemovalParams` is passed by reference and has the same form.
- `DescribeParams` with `--clear` still sends `"description": null`, which the server needs to be present.
- **Refusals.** The seven mesh messages, the four of postgres, the one of `mesh remove` and the one of an unconfirmed join were compared with the old text. Same words, standard error, exit status 1. `end-former-secrets` still lists the nodes before it refuses.
- The order of requests in `mesh remove` is the same: review, again for `--keep-all`, again for `--undo-all`, then status.
- **`show.rs`.** `entry` gives the same bytes with and without "let in by" and "removed by", for all of "stays", "removed", "comes back" and both forms of "stays removed". Names, IDs and signers are still escaped. A write that fails still stops at the same line.
- `one_line` was moved without change, and every caller still calls it. The version `replace-process` prints is still escaped.
- **Times.** `metrics` now pads the time to 20 columns, where jiff's own writer ignores the width. It is 20 characters already, so no byte moves.

### Console

- **Refused, closed and opened again**, at each of the description, DNS names, add identity, drop secret, leave, give up, cancel invite, discard and replace dialogs. The error is cleared on opening in each, before and after, and the text field is reset on opening in `HostPanel`.
- **Slow request.** The dialog cannot be closed while one is in flight, by Cancel, Escape or the backdrop, before or after. Where the component goes away meanwhile (the last invite expires, or the mesh goes out of reach), the dialog goes with it as before, and the page's `refetch` or `refresh` still runs.
- Closing, refreshing and telling of the departure come in the same order as before.
- **`useJoin`.** Its state and the old `joinOpen` both lived in `Running`, so they are lost together when the mesh stops running. Closing an outcome clears the ticket, the result, the error and the open state, and opening clears all but the last, as before. `start` ignores the click event it is given.
- **`ActionDialog`.** The defaults are the old values, and none of the postgres dialogs or `ConfirmDialog` passes either new prop.
- **`RemoveDialog`.** Its button now gets `color="error"`, which is the default of its tier. The order of the progress bar, the warning and the error is the same, as are the disabled states and the button labels. `toggled` goes by `kept` and `undone`, as the two branches did. Keeping a signer still drops the undos of its removals.
- **Tables.** Titles, headings, order, column widths and the wording of rows are the same for host, device and dormant nodes, with an unknown type and with no time to show.
- **`meshNote`**, over versions that differ, are equal or are unknown, with libraries listed, empty, null or absent, and with no instance. The note, the button and the text of the dialog are the same, including when the dialog is still open once the process is current.
- **`MeshStatus`.** `answers.rs` gives every member that `RunningMesh` says is there, and only `description`, `node_type` and `secret_changed_at` can be null. Both ways of having no node, in the mesh process and in the daemon, go through `without_a_node`, which always has a problem. The daemon passes the process's answer on unread, so a mesh process that left one of these arrays out would now break the page where `?? []` allowed for it. No released build does, since none has been released with a mesh process, and the present one sends them all.
- **Hooks.** No dependency list changed. The callbacks are remade on every render, as they were.
- **Tests.** Each assertion that was removed has its like in `sent`, `closed` or `confirms`. `confirms` asserts more than before for cancelling an invite, leaving, giving an identity up and dropping the old secret, where it also reads what the dialog says or that nothing was sent early. The added `JoinResult` case pins the whole output.
