import AddIcon from "@mui/icons-material/Add";
import DeleteOutlineIcon from "@mui/icons-material/DeleteOutlineOutlined";
import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Alert,
  Box,
  Button,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  Paper,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import {
  IconActionButton,
  SolidActionButton,
} from "../components/ActionButton";
import { ConnectedClients } from "../components/ConnectedClients";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useEventRefresh } from "../hooks/useEventRefresh";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import type { AuthorizedKey, ConnectedClients as Clients, SeedlingEvent } from "../lib/types";

const CLIENT_EVENTS: Set<string> = new Set([
  "WebSessionStarted", "WebSessionStopped", "WebSessionModeChanged",
  "ShellStarted", "ShellExited",
  "ForwardStarted", "ForwardStopped",
]);

const isClientEvent = (ev: SeedlingEvent) => CLIENT_EVENTS.has(ev.type);

// spec: UI#auth
export default function Keys() {
  const { data, loading, error, refetch } =
    useOiQuery<AuthorizedKey[]>("/keys/list", {});
  const clients = useOiQuery<Clients>("/connected-clients/list", {});
  // spec: UI#connected-clients
  useEventRefresh(clients.refetch, isClientEvent);
  const { execute, loading: mutating, error: mutateError, clearError } =
    useOiAction();

  const [dialogOpen, setDialogOpen] = useState(false);
  const [fingerprint, setFingerprint] = useState("");
  const [label, setLabel] = useState("");
  const [revoking, setRevoking] = useState<AuthorizedKey | null>(null);

  const fingerprintRe = /^[0-9a-f]{64}$/;
  const fingerprintValid = fingerprintRe.test(fingerprint.trim());

  const openAdd = () => {
    setFingerprint("");
    setLabel("");
    clearError();
    setDialogOpen(true);
  };

  const submitAdd = async () => {
    const result = await execute("/keys/authorise", {
      fingerprint: fingerprint.trim(),
      label: label.trim() || "unnamed",
    });
    if (result === null) return;
    setDialogOpen(false);
    refetch();
  };

  const submitRevoke = async () => {
    if (!revoking) return;
    if ((await execute("/keys/revoke", { fingerprint: revoking.fingerprint })) === null) return;
    setRevoking(null);
    refetch();
  };

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Auth
        </Typography>
        <IconActionButton
          safety="read"
          tooltip="Refresh"
          onClick={() => {
            refetch();
            clients.refetch();
          }}
          disabled={loading || clients.loading}
        >
          <RefreshIcon />
        </IconActionButton>
      </Box>
      <Stack spacing={3}>
        <Box>
          <Box sx={{ display: "flex", alignItems: "center", mb: 1, gap: 1 }}>
            <Typography variant="subtitle1" sx={{ fontWeight: 600, flexGrow: 1 }}>
              Authorised OI keys
            </Typography>
            <SolidActionButton
              safety="dangerous"
              size="small"
              startIcon={<AddIcon />}
              onClick={openAdd}
            >
              Authorise key
            </SolidActionButton>
          </Box>
          <Typography
            variant="caption"
            sx={{ color: "text.secondary", display: "block", mb: 1 }}
          >
            Clients identify themselves with a 32-byte SPKI fingerprint of an
            Ed25519 or P-384 raw public key. Only fingerprints listed here may
            open OI connections.
          </Typography>
          {error && <OiErrorAlert error={error} />}
          {loading && !data && (
            <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
              <CircularProgress />
            </Box>
          )}
          {data && data.length === 0 && (
            <Alert severity="warning">
              No authorised keys. Until at least one key is authorised, OI clients
              cannot connect.
            </Alert>
          )}
          {data && data.length > 0 && (
            <TableContainer component={Paper} variant="outlined">
              <Table size="small">
                <TableHead>
                  <TableRow>
                    <TableCell>Label</TableCell>
                    <TableCell>Fingerprint (sha256)</TableCell>
                    <TableCell>Added</TableCell>
                    <TableCell align="right">Actions</TableCell>
                  </TableRow>
                </TableHead>
                <TableBody>
                  {data.map((k) => (
                    <TableRow key={k.fingerprint} hover>
                      <TableCell>{k.label}</TableCell>
                      <TableCell sx={{ fontFamily: "monospace", fontSize: "0.8rem" }}>
                        {k.fingerprint}
                      </TableCell>
                      <TableCell>
                        {k.added_at ? new Date(k.added_at * 1000).toLocaleString() : "—"}
                      </TableCell>
                      <TableCell align="right">
                        <IconActionButton
                          safety="dangerous"
                          tooltip="Revoke"
                          onClick={() => {
                            clearError();
                            setRevoking(k);
                          }}
                        >
                          <DeleteOutlineIcon fontSize="small" />
                        </IconActionButton>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </TableContainer>
          )}
        </Box>
        {clients.error && <OiErrorAlert error={clients.error} />}
        {clients.data && (
          <ConnectedClients clients={clients.data} onChanged={clients.refetch} />
        )}
      </Stack>
      <Dialog open={dialogOpen} onClose={() => setDialogOpen(false)} fullWidth maxWidth="sm">
        <DialogTitle>Authorise OI key</DialogTitle>
        <DialogContent>
          <Stack spacing={2} sx={{ mt: 1 }}>
            <TextField
              label="Fingerprint"
              placeholder="64 lowercase hex characters"
              fullWidth
              value={fingerprint}
              onChange={(e) => setFingerprint(e.target.value)}
              error={fingerprint.length > 0 && !fingerprintValid}
              helperText={
                fingerprint.length > 0 && !fingerprintValid
                  ? "Expected 64 lowercase hex characters (sha256)"
                  : "Run `seedling-ctl client fingerprint` on the client to read its fingerprint"
              }
              slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
            />
            <TextField
              label="Label"
              placeholder="e.g. felix-laptop, ci-runner"
              fullWidth
              value={label}
              onChange={(e) => setLabel(e.target.value)}
              helperText="Free-text description shown in lists; defaults to 'unnamed'."
            />
            {mutateError && <OiErrorAlert error={mutateError} />}
          </Stack>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setDialogOpen(false)} disabled={mutating}>
            Cancel
          </Button>
          <SolidActionButton
            safety="dangerous"
            onClick={submitAdd}
            disabled={!fingerprintValid || mutating}
          >
            Authorise
          </SolidActionButton>
        </DialogActions>
      </Dialog>
      <Dialog open={revoking !== null} onClose={() => setRevoking(null)} fullWidth maxWidth="sm">
        <DialogTitle>Revoke OI key</DialogTitle>
        <DialogContent>
          {revoking && (
            <Stack spacing={2} sx={{ mt: 1 }}>
              <Typography>
                Revoke <strong>{revoking.label}</strong>? Any active
                connections from this key remain open until they next reconnect.
              </Typography>
              <Box sx={{ fontFamily: "monospace", fontSize: "0.8rem", color: "text.secondary" }}>
                {revoking.fingerprint}
              </Box>
              {mutateError && <OiErrorAlert error={mutateError} />}
            </Stack>
          )}
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setRevoking(null)} disabled={mutating}>
            Cancel
          </Button>
          <SolidActionButton
            safety="dangerous"
            onClick={submitRevoke}
            disabled={mutating}
          >
            Revoke
          </SolidActionButton>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
