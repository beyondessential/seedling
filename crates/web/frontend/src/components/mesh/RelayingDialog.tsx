import { TextField, Typography } from "@mui/material";
import { useCallback, useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import type { MeshRelayedPair, MeshRelaying } from "../../lib/types";
import { OutlinedActionButton } from "../ActionButton";
import { ActionDialog } from "../ActionDialog";
import { RelayedTable } from "./RelayedTable";

/** A limit as the operator typed it in Mbit/s, in bits per second, nothing
 *  where the field is empty, or `undefined` where it is not a limit. */
// spec: MSHM#setting-how-the-host-relays
export function limitOf(text: string): number | null | undefined {
  const given = text.trim();
  if (given === "") return null;
  const bits = Math.round(Number(given) * 1e6);
  return Number.isFinite(bits) && bits >= 1 ? bits : undefined;
}

/** The limit on how fast the host relays, and the way to stop it relaying. */
// spec: UI#mesh
export function RelayingDialog({
  relaying,
  relayed,
  onChanged,
  onClose,
}: {
  relaying: MeshRelaying;
  /** Who the host relays for, `null` while that could not be read. */
  relayed: MeshRelayedPair[] | null;
  onChanged: () => void;
  onClose: () => void;
}) {
  const [text, setText] = useState(relaying.limit === null ? "" : String(relaying.limit / 1e6));
  const [stopping, setStopping] = useState(false);
  const { execute, loading, error } = useOiAction();
  const set = async (params: unknown) => {
    if ((await execute("/mesh/relaying/set", params)) !== null) {
      onChanged();
      onClose();
    }
  };
  const limit = limitOf(text);
  // The button pressed to get here is gone, so focus would fall to the page.
  const takeFocus = useCallback((warning: HTMLElement | null) => warning?.focus(), []);

  // spec: MSHM#setting-how-the-host-relays
  if (stopping) {
    return (
      <ActionDialog
        title="Turn relaying off?"
        submitLabel="Turn off"
        safety="dangerous"
        canSubmit={relayed !== null}
        loading={loading}
        error={error}
        onSubmit={() => void set({ enabled: false })}
        onClose={onClose}
      >
        <Typography ref={takeFocus} tabIndex={-1}>
          {relayed === null
            ? "Could not tell which nodes are using this server as a relay."
            : relayed.length > 0
              ? "These nodes can no longer reach each other through this server. Any pair with no other path is cut off."
              : "No nodes are using this server as a relay now."}
        </Typography>
        {!!relayed?.length && <RelayedTable pairs={relayed} />}
      </ActionDialog>
    );
  }
  return (
    <ActionDialog
      title="Relaying"
      submitLabel="Save"
      safety="write"
      canSubmit={limit !== undefined}
      loading={loading}
      error={error}
      aside={
        <OutlinedActionButton safety="dangerous" onClick={() => setStopping(true)}>
          Turn off
        </OutlinedActionButton>
      }
      onSubmit={() => void set({ limit })}
      onClose={onClose}
    >
      <TextField
        label="Limit (Mbit/s)"
        fullWidth
        autoFocus
        error={limit === undefined}
        helperText={
          limit === undefined ? "A number above 0, or empty for no limit" : "Empty for no limit"
        }
        value={text}
        onChange={(e) => setText(e.target.value)}
      />
    </ActionDialog>
  );
}
