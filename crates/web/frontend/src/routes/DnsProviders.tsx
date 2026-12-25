import AddIcon from "@mui/icons-material/Add";
import DeleteOutlineIcon from "@mui/icons-material/DeleteOutlineOutlined";
import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Alert,
  Box,
  Button,
  Chip,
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
import { Link } from "react-router-dom";
import {
  IconActionButton,
  OutlinedActionButton,
  SolidActionButton,
} from "../components/ActionButton";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import { formatUnixTime } from "../lib/relative";
import type { TlsDnsProvidersResponse } from "../lib/types";

interface UpsertResult {
  auto_policy_created?: boolean;
}

// spec: UI#certificates
export default function DnsProviders() {
  const { data, loading, error, refetch } = useOiQuery<TlsDnsProvidersResponse>(
    "/tls/dns-providers/list",
    {},
  );
  const remove = useOiAction();
  const { clearError } = remove;
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  const [policyCreated, setPolicyCreated] = useState(false);

  const submitRemove = async () => {
    if (!removing) return;
    if ((await remove.execute("/tls/dns-providers/delete", { name: removing })) === null) return;
    setRemoving(null);
    refetch();
  };

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          DNS providers
        </Typography>
        <IconActionButton safety="read" tooltip="Refresh" onClick={refetch} disabled={loading}>
          <RefreshIcon />
        </IconActionButton>
        <OutlinedActionButton
          safety="write"
          size="small"
          startIcon={<AddIcon />}
          onClick={() => setAdding(true)}
        >
          Add
        </OutlinedActionButton>
      </Box>
      <Typography variant="body2" sx={{ color: "text.secondary", mb: 2 }}>
        Credentials used by the ACME-DNS-01 strategy. Stored encrypted at
        rest; never returned by any operator endpoint.
      </Typography>
      {policyCreated && (
        <Alert severity="info" sx={{ mb: 2 }} onClose={() => setPolicyCreated(false)}>
          Every domain without a policy of its own now uses this provider, under a new{" "}
          <code>*</code> policy on <Link to="/certificates">TLS certificates</Link>.
        </Alert>
      )}
      {error && <OiErrorAlert error={error} />}
      {loading && !data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {data && data.providers.length === 0 && (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          No DNS providers configured. Add one to enable ACME-DNS-01.
        </Typography>
      )}
      {data && data.providers.length > 0 && (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>Name</TableCell>
                <TableCell>Kind</TableCell>
                <TableCell>Updated</TableCell>
                <TableCell align="right" />
              </TableRow>
            </TableHead>
            <TableBody>
              {data.providers.map((p) => (
                <TableRow key={p.name} hover>
                  <TableCell sx={{ fontFamily: "monospace" }}>{p.name}</TableCell>
                  <TableCell>
                    <Chip label={p.kind} size="small" variant="outlined" />
                  </TableCell>
                  <TableCell>
                    <Typography variant="caption" sx={{ color: "text.secondary" }}>
                      {formatUnixTime(p.updated_at)}
                    </Typography>
                  </TableCell>
                  <TableCell align="right">
                    <IconActionButton
                      safety="dangerous"
                      tooltip="Delete provider"
                      onClick={() => {
                        clearError();
                        setRemoving(p.name);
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
      <UpsertProviderDialog
        open={adding}
        onClose={() => setAdding(false)}
        onSubmitted={(result) => {
          setAdding(false);
          setPolicyCreated(result.auto_policy_created === true);
          refetch();
        }}
      />
      {removing !== null && (
        <ConfirmDialog
          title="Delete DNS provider"
          consequence={`Delete provider "${removing}"? This is refused if any policy references it.`}
          confirmLabel="Delete"
          safety="dangerous"
          loading={remove.loading}
          error={remove.error}
          onConfirm={() => void submitRemove()}
          onClose={() => setRemoving(null)}
        />
      )}
    </Box>
  );
}

interface UpsertProviderDialogProps {
  open: boolean;
  onClose: () => void;
  onSubmitted: (result: UpsertResult) => void;
}

function UpsertProviderDialog({
  open,
  onClose,
  onSubmitted,
}: UpsertProviderDialogProps) {
  const [name, setName] = useState("");
  const [accessKeyId, setAccessKeyId] = useState("");
  const [secretAccessKey, setSecretAccessKey] = useState("");
  const [region, setRegion] = useState("us-east-1");
  const [submitting, setSubmitting] = useState(false);
  const { execute, error, clearError } = useOiAction();

  const reset = () => {
    setName("");
    setAccessKeyId("");
    setSecretAccessKey("");
    setRegion("us-east-1");
    clearError();
  };

  const close = () => {
    reset();
    onClose();
  };

  const trimmedName = name.trim();
  const valid =
    trimmedName.length > 0 && accessKeyId.length > 0 && secretAccessKey.length > 0;

  const submit = async () => {
    setSubmitting(true);
    try {
      const result = await execute("/tls/dns-providers/upsert", {
        name: trimmedName,
        kind: "route53",
        config: {
          access_key_id: accessKeyId,
          secret_access_key: secretAccessKey,
          region,
        },
      });
      if (result !== null) {
        reset();
        onSubmitted(result as UpsertResult);
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Dialog open={open} onClose={close} fullWidth maxWidth="sm">
      <DialogTitle>Add DNS provider</DialogTitle>
      <DialogContent>
        <Stack spacing={2} sx={{ mt: 1 }}>
          {error && (
            <Alert severity="error" onClose={clearError}>
              {error.message}
            </Alert>
          )}
          <TextField
            label="Name"
            placeholder="e.g. primary, ops-account"
            value={name}
            onChange={(e) => setName(e.target.value)}
            fullWidth
            helperText="Operator-chosen identifier referenced by policies"
          />
          <TextField label="Kind" value="Route 53" disabled fullWidth />
          <TextField
            label="Access key ID"
            value={accessKeyId}
            onChange={(e) => setAccessKeyId(e.target.value)}
            fullWidth
            slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
          />
          <TextField
            label="Secret access key"
            type="password"
            value={secretAccessKey}
            onChange={(e) => setSecretAccessKey(e.target.value)}
            fullWidth
            slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
          />
          <TextField
            label="Region"
            value={region}
            onChange={(e) => setRegion(e.target.value)}
            fullWidth
            helperText="Route 53 itself is global; this is the SDK signer region"
          />
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={close} disabled={submitting}>
          Cancel
        </Button>
        <SolidActionButton
          safety="write"
          onClick={submit}
          disabled={!valid || submitting}
        >
          Save
        </SolidActionButton>
      </DialogActions>
    </Dialog>
  );
}
