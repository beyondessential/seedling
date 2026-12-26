import {
  Box,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  FormControlLabel,
  Radio,
  RadioGroup,
  Stack,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import type { MeshIssuedInvite, MeshNodeType, MeshStatus } from "../../lib/types";
import { ActionDialog } from "../ActionDialog";
import { CopyField } from "../CopyField";
import { mono, TYPE_NAMES } from "./nodes";
import { RadioCard } from "./RadioCard";

const HOST_TYPES = [
  { type: "host_signer", detail: "a Seedling server" },
  { type: "host_member", detail: "another server" },
] as const;

const DAYS = [1, 7, 30];

const secondary = { color: "text.secondary" };
const plainFieldset = { border: 0, p: 0, m: 0, minWidth: 0 };

interface Issued {
  invite: MeshIssuedInvite;
  days: number;
}

function Legend({ children }: { children: string }) {
  return (
    <Typography component="legend" variant="caption" sx={{ ...secondary, p: 0 }}>
      {children}
    </Typography>
  );
}

function ColumnHeading({ name, detail }: { name: string; detail: string }) {
  return (
    <Typography variant="body2" sx={{ pl: 0.5 }}>
      {name}
      <Typography variant="caption" component="span" sx={{ ...secondary, display: "block" }}>
        {detail}
      </Typography>
    </Typography>
  );
}

/** Creates a ticket, and then shows it until it is closed. */
// spec: UI#mesh
export function InviteDialog({
  status,
  onIssued,
  onClose,
}: {
  status: MeshStatus;
  onIssued: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const [nodeType, setNodeType] = useState<MeshNodeType>("host_signer");
  const [more, setMore] = useState("");
  const [days, setDays] = useState(DAYS[0]);
  // Held only here, so that the ticket is gone once the operator closes it.
  const [issued, setIssued] = useState<Issued | null>(null);

  const submit = async () => {
    const result = await execute("/mesh/invites/issue", {
      node_type: nodeType,
      addresses: more.split(/[\s,]+/).filter(Boolean),
      days,
    });
    if (result === null) return;
    setIssued({ invite: result as MeshIssuedInvite, days });
    onIssued();
  };

  if (issued) return <TicketDialog {...issued} onClose={onClose} />;

  return (
    <ActionDialog
      title="New invite"
      submitLabel="Create ticket"
      safety="write"
      loading={loading}
      error={error}
      onSubmit={() => void submit()}
      onClose={onClose}
    >
      <Box component="fieldset" sx={plainFieldset}>
        <Legend>For</Legend>
        <Box
          sx={{
            display: "grid",
            gridTemplateColumns: { xs: "1fr 1fr", sm: "minmax(0, 1fr) repeat(2, minmax(0, 1fr))" },
            gap: 1,
            alignItems: "center",
          }}
        >
          <Box sx={{ display: { xs: "none", sm: "block" } }} />
          <ColumnHeading name="Signer" detail="can let others in" />
          <ColumnHeading name="Member" detail="cannot let others in" />
          <Box sx={{ gridColumn: { xs: "1 / -1", sm: "auto" } }}>
            <ColumnHeading name="Host node" detail="a server" />
          </Box>
          {HOST_TYPES.map(({ type, detail }) => (
            <RadioCard
              key={type}
              name="node-type"
              label={TYPE_NAMES[type]}
              detail={detail}
              checked={nodeType === type}
              onChoose={() => setNodeType(type)}
            />
          ))}
        </Box>
      </Box>
      <Box component="fieldset" sx={plainFieldset}>
        <Legend>Addresses</Legend>
        <Box component="ul" sx={{ listStyle: "none", p: 0, mt: 0.5, mb: 1.5 }}>
          {(status.addresses ?? []).map(({ address, learned }) => (
            <Typography component="li" variant="body2" key={address}>
              <Box component="span" sx={mono}>
                {address}
              </Box>{" "}
              {learned && (
                <Typography component="span" variant="caption" sx={secondary}>
                  seen by other nodes
                </Typography>
              )}
            </Typography>
          ))}
          {(status.names ?? []).map((name) => (
            <Typography component="li" variant="body2" key={name} sx={mono}>
              {name}
            </Typography>
          ))}
        </Box>
        <TextField
          size="small"
          fullWidth
          placeholder="Add an address or name, such as central.example.org"
          value={more}
          onChange={(e) => setMore(e.target.value)}
          slotProps={{ htmlInput: { "aria-label": "Add an address or name", style: mono } }}
        />
      </Box>
      <Box component="fieldset" sx={plainFieldset}>
        <Legend>Expires</Legend>
        <RadioGroup row value={days} onChange={(e) => setDays(Number(e.target.value))}>
          {DAYS.map((n) => (
            <FormControlLabel
              key={n}
              value={n}
              control={<Radio size="small" />}
              slotProps={{ typography: { variant: "body2" } }}
              label={n === 1 ? "in 1 day" : `in ${n} days`}
            />
          ))}
        </RadioGroup>
      </Box>
    </ActionDialog>
  );
}

// spec: UI#mesh
function TicketDialog({ invite, days, onClose }: Issued & { onClose: () => void }) {
  return (
    <Dialog open onClose={onClose} fullWidth maxWidth="sm">
      <DialogTitle>Ticket for a {TYPE_NAMES[invite.node_type].toLowerCase()}</DialogTitle>
      <DialogContent>
        <Stack spacing={2} sx={{ mt: 1 }}>
          <CopyField label="Ticket" value={invite.ticket} multiline />
          <Typography variant="body2">
            Paste it into the other server’s Mesh page within {days === 1 ? "a day" : `${days} days`}.
          </Typography>
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>Close</Button>
      </DialogActions>
    </Dialog>
  );
}
