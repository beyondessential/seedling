import { Box, TextField, Typography } from "@mui/material";
import { useCallback, useId, useState } from "react";
import type { OiQueryState } from "../../hooks/useOi";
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

/** Who the host relays for, as far as that has been read. */
export type RelayedRead = MeshRelayedPair[] | "loading" | "failed";

/** What a query for who the host relays for has established. A list is given
 *  only while the last read to finish succeeded. */
// spec: MSHM#setting-how-the-host-relays
export function useRelayedRead({
  data,
  loading,
  error,
}: OiQueryState<MeshRelayedPair[]>): RelayedRead {
  // A failed read leaves the last good list in place, and the next one clears
  // the error while in flight, so the outcome of the last to finish is kept.
  const [failed, setFailed] = useState(false);
  if (!loading && failed !== (error !== null)) setFailed(error !== null);
  return failed ? "failed" : (data ?? "loading");
}

/** What turning relaying off would do, as far as can be told. */
// spec: MSHM#setting-how-the-host-relays
function warningOf(relayed: RelayedRead): string {
  if (relayed === "loading") return "Reading which nodes are using this server as a relay…";
  if (relayed === "failed") {
    return "Could not tell which nodes are using this server as a relay. Relaying cannot be turned off until that is known.";
  }
  return relayed.length > 0
    ? "These nodes can no longer reach each other through this server. Any pair with no other path is cut off."
    : "No nodes are using this server as a relay now.";
}

/** The limit on how fast the host relays, and the way to stop it relaying. */
// spec: UI#mesh
export function RelayingDialog({
  relaying,
  relayed,
  onChanged,
  onTurnedOff,
  onClose,
}: {
  relaying: MeshRelaying;
  relayed: RelayedRead;
  onChanged: () => void;
  onTurnedOff: () => void;
  onClose: () => void;
}) {
  const [text, setText] = useState(relaying.limit === null ? "" : String(relaying.limit / 1e6));
  const [stopping, setStopping] = useState(false);
  const { execute, loading, error } = useOiAction();
  const set = async (params: unknown, onSet?: () => void) => {
    if ((await execute("/mesh/relaying/set", params)) !== null) {
      onSet?.();
      onChanged();
      onClose();
    }
  };
  const limit = limitOf(text);
  // The button pressed to get here is gone, so focus would fall to the page.
  const takeFocus = useCallback((question: HTMLElement | null) => question?.focus(), []);
  const warningId = useId();

  // spec: MSHM#setting-how-the-host-relays
  if (stopping) {
    return (
      <ActionDialog
        title="Turn relaying off?"
        submitLabel="Turn off"
        safety="dangerous"
        canSubmit={Array.isArray(relayed)}
        loading={loading}
        error={error}
        onSubmit={() => void set({ enabled: false }, onTurnedOff)}
        onClose={onClose}
      >
        <Box
          ref={takeFocus}
          tabIndex={-1}
          role="group"
          aria-label="Turn relaying off?"
          aria-describedby={warningId}
          sx={{ display: "flex", flexDirection: "column", gap: 2 }}
        >
          <Typography id={warningId} aria-live="polite">
            {warningOf(relayed)}
          </Typography>
          {Array.isArray(relayed) && relayed.length > 0 && <RelayedTable pairs={relayed} />}
        </Box>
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
