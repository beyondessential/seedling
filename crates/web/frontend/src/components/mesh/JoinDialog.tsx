import {
  Box,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  Paper,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableRow,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import type { MeshJoinResult, MeshNodeSummary } from "../../lib/types";
import { ActionDialog } from "../ActionDialog";
import { SolidActionButton } from "../ActionButton";
import { OiErrorAlert } from "../OiErrorAlert";
import { More, mono, nameOf, NodeInText, NodeName } from "./nodes";

const lastRow = { "& tr:last-child td": { borderBottom: 0 } };

function TicketField({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  return (
    <TextField
      fullWidth
      multiline
      minRows={3}
      placeholder="Ticket"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      slotProps={{ htmlInput: { "aria-label": "Ticket", style: { ...mono, fontSize: "0.875rem" } } }}
    />
  );
}

function NodeList({ nodes, unlisted }: { nodes: MeshNodeSummary[]; unlisted: number }) {
  return (
    <Box>
      <Paper variant="outlined">
        <Table size="small" sx={lastRow}>
          <TableBody>
            {nodes.map((node) => (
              <TableRow key={node.node_id}>
                <TableCell>
                  <NodeName node={node} />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </Paper>
      <More unlisted={unlisted} />
    </Box>
  );
}

/** One ticket being redeemed, and whether the dialog that takes it is open. The
 *  page holds it, since what came of the ticket has to stay on screen while the
 *  page changes under it. */
export function useJoin(onChanged: () => void) {
  const { execute, loading, error, clearError } = useOiAction();
  const [ticket, setTicket] = useState("");
  const [result, setResult] = useState<MeshJoinResult | null>(null);
  const [open, setOpen] = useState(false);
  // The other servers agreed to so far, which are shown over several answers
  // where one has no room for them all.
  // spec: MSHM#joining
  const [agreed, setAgreed] = useState<string[]>([]);
  const join = async (to: MeshNodeSummary[]) => {
    const confirmed = [...new Set([...agreed, ...to.map((node) => node.node_id)])];
    const answer = await execute("/mesh/join", { ticket: ticket.trim(), confirmed });
    if (answer === null) return;
    setAgreed(confirmed);
    setResult(answer as MeshJoinResult);
    onChanged();
  };
  const reset = (nowOpen: boolean) => {
    setTicket("");
    setResult(null);
    setAgreed([]);
    clearError();
    setOpen(nowOpen);
  };
  return {
    ticket,
    setTicket,
    ready: ticket.trim() !== "",
    result,
    agreed,
    join,
    loading,
    error,
    open,
    start: () => reset(true),
    close: () => reset(false),
  };
}

type Joining = ReturnType<typeof useJoin>;

/** What a ticket came to: other servers to agree to first, or the two hosts in
 *  one mesh. */
// spec: UI#mesh
// spec: MSHM#joining
export function JoinOutcome({ joining, result }: { joining: Joining; result: MeshJoinResult }) {
  const { agreed, join, close, loading, error } = joining;
  const { outcome, node, hosts, hosts_unlisted, devices, removed, removed_unlisted } = result;
  if (outcome === "unconfirmed") {
    const listed = new Set(hosts.map((host) => host.node_id));
    const unseen = hosts_unlisted - agreed.filter((id) => !listed.has(id)).length;
    return (
      <ActionDialog
        title={`Join ${nameOf(node)}?`}
        submitLabel={unseen > 0 ? "Show the rest" : "Join"}
        safety="write"
        loading={loading}
        error={error}
        onSubmit={() => void join(hosts)}
        onClose={close}
      >
        <Typography variant="body2">
          <NodeInText node={node} /> comes with these servers, which this server and those it is
          with would trust too.
        </Typography>
        <NodeList nodes={hosts} unlisted={hosts_unlisted} />
        {devices > 0 && (
          <Typography variant="body2">
            {devices === 1 ? "1 device comes with them." : `${devices} devices come with them.`}
          </Typography>
        )}
      </ActionDialog>
    );
  }
  return (
    <Dialog open onClose={close} fullWidth maxWidth="sm">
      <DialogTitle>{outcome === "joined" ? "Joined" : "Already joined"}</DialogTitle>
      <DialogContent>
        <Stack spacing={2}>
          <Typography variant="body2">
            {outcome === "joined" ? (
              <>
                This server and <NodeInText node={node} /> have let each other in.
              </>
            ) : (
              <>
                This server and <NodeInText node={node} /> already trust each other. This server
                now has the current stealth secret.
              </>
            )}
          </Typography>
          {removed.length > 0 && (
            <>
              <Typography variant="body2">
                {nameOf(node)} had removed these, so this server has too.
              </Typography>
              <NodeList nodes={removed} unlisted={removed_unlisted} />
            </>
          )}
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={close}>Close</Button>
      </DialogActions>
    </Dialog>
  );
}

// spec: UI#mesh
export function JoinDialog({ joining }: { joining: Joining }) {
  return (
    <ActionDialog
      title="Join with a ticket"
      submitLabel="Join"
      safety="write"
      canSubmit={joining.ready}
      loading={joining.loading}
      error={joining.error}
      onSubmit={() => void joining.join([])}
      onClose={joining.close}
    >
      <TicketField value={joining.ticket} onChange={joining.setTicket} />
    </ActionDialog>
  );
}

/** The same, on the page of a host that is in a mesh of one. */
// spec: UI#mesh
export function JoinPanel({ joining }: { joining: Joining }) {
  return (
    <Paper variant="outlined" sx={{ p: 2 }}>
      <Stack spacing={1.5} sx={{ alignItems: "flex-start" }}>
        <Typography variant="subtitle1" sx={{ fontWeight: 600 }}>
          Join with a ticket
        </Typography>
        <TicketField value={joining.ticket} onChange={joining.setTicket} />
        {joining.error && !joining.result && <OiErrorAlert error={joining.error} />}
        <SolidActionButton
          safety="write"
          size="small"
          disabled={!joining.ready || joining.loading}
          onClick={() => void joining.join([])}
        >
          Join
        </SolidActionButton>
      </Stack>
    </Paper>
  );
}
