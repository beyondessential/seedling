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
  MenuItem,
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
import { useEffect, useState } from "react";
import {
  IconActionButton,
  OutlinedActionButton,
  SolidActionButton,
} from "../components/ActionButton";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { TlsHostnamesTable } from "../components/TlsHostnamesTable";
import type { OiQueryError } from "../hooks/useOi";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import { formatUnixTime } from "../lib/relative";
import { POLICY_STRATEGIES, STRATEGY_LABEL, TLS_MODE_HELP } from "../lib/strategies";
import type {
  TlsCertificate,
  TlsCertificatesResponse,
  TlsCsrBeginResponse,
  TlsCsrGetResponse,
  TlsDnsProvider,
  TlsDnsProvidersResponse,
  TlsHostnamesResponse,
  TlsPoliciesResponse,
  TlsPolicy,
  TlsPolicyStrategy,
} from "../lib/types";

// spec: UI#certificates
export default function Certificates() {
  const {
    data: providers,
    loading: providersLoading,
    error: providersError,
    refetch: refetchProviders,
  } = useOiQuery<TlsDnsProvidersResponse>("/tls/dns-providers/list", {});
  const {
    data: policies,
    loading: policiesLoading,
    error: policiesError,
    refetch: refetchPolicies,
  } = useOiQuery<TlsPoliciesResponse>("/tls/policies/list", {});
  const {
    data: certs,
    loading: certsLoading,
    error: certsError,
    refetch: refetchCerts,
  } = useOiQuery<TlsCertificatesResponse>("/tls/certificates/list", {});

  const { execute, error: actionError, clearError } = useOiAction();

  const [policyDialog, setPolicyDialog] = useState(false);
  const [uploadDialog, setUploadDialog] = useState(false);
  // Open with the certificate being renewed, or with null for a fresh CSR.
  const [csrBegin, setCsrBegin] = useState<{ renewing: TlsCertificate | null } | null>(null);
  const [csrShow, setCsrShow] = useState<{ id: number; csrPem: string } | null>(null);
  const [csrUpload, setCsrUpload] = useState<TlsCertificate | null>(null);
  const [removingPolicy, setRemovingPolicy] = useState<string | null>(null);
  const [deletingCert, setDeletingCert] = useState<TlsCertificate | null>(null);

  const refreshAll = () => {
    refetchProviders();
    refetchPolicies();
    refetchCerts();
  };

  const anyLoading = providersLoading || policiesLoading || certsLoading;

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          TLS certificates
        </Typography>
        <IconActionButton
          safety="read"
          tooltip="Refresh"
          onClick={refreshAll}
          disabled={anyLoading}
        >
          <RefreshIcon />
        </IconActionButton>
      </Box>
      <Typography
        variant="body2"
        sx={{ color: "text.secondary", mb: 2 }}
      >
        Per-domain rollup of every TLS-terminating ingress in the system. A
        domain that nothing pins gets its certificate from the first that applies
        of Canopy, ACME DNS-01 and ACME HTTP-01. Tailnet names use Tailscale, and
        internal names the internal CA.
      </Typography>

      {actionError && (
        <Alert severity="error" sx={{ mb: 2 }} onClose={clearError}>
          {actionError.message}
        </Alert>
      )}

      <Stack spacing={4}>
        <TlsHostnamesTable />

        <PoliciesSection
          policies={policies?.policies ?? []}
          loading={policiesLoading}
          error={policiesError ?? providersError}
          onAdd={() => {
            clearError();
            setPolicyDialog(true);
          }}
          onClear={(hostname) => {
            clearError();
            setRemovingPolicy(hostname);
          }}
        />

        <ManualCertsSection
          certs={(certs?.certificates ?? []).filter(
            (c) => c.origin === "manual" || c.origin === "csr",
          )}
          loading={certsLoading}
          error={certsError}
          onUpload={() => {
            clearError();
            setUploadDialog(true);
          }}
          onDelete={(c) => {
            clearError();
            setDeletingCert(c);
          }}
          onGenerateCsr={() => {
            clearError();
            setCsrBegin({ renewing: null });
          }}
          onRenew={(c) => {
            clearError();
            setCsrBegin({ renewing: c });
          }}
          onShowCsr={async (id) => {
            clearError();
            const result = (await execute("/tls/certificates/csr/get", {
              id,
            })) as TlsCsrGetResponse | null;
            if (result === null) return;
            setCsrShow({ id: result.id, csrPem: result.csr_pem });
          }}
          onUploadCsrCert={(c) => {
            clearError();
            setCsrUpload(c);
          }}
          onCancelCsr={async (c) => {
            clearError();
            if ((await execute("/tls/certificates/csr/cancel", { id: c.id })) === null) return;
            refetchCerts();
          }}
        />
      </Stack>

      {policyDialog && (
        <SetPolicyDialog
          providers={providers?.providers ?? []}
          onClose={() => setPolicyDialog(false)}
          onSubmitted={() => {
            refetchPolicies();
            setPolicyDialog(false);
          }}
        />
      )}
      <UploadManualCertDialog
        open={uploadDialog}
        onClose={() => setUploadDialog(false)}
        onSubmitted={() => {
          refetchCerts();
          setUploadDialog(false);
        }}
      />
      <CsrBeginDialog
        open={csrBegin !== null}
        renewing={csrBegin?.renewing ?? null}
        onClose={() => setCsrBegin(null)}
        onSubmitted={(result) => {
          refetchCerts();
          setCsrBegin(null);
          setCsrShow({ id: result.id, csrPem: result.csr_pem });
        }}
      />
      <CsrShowDialog
        open={csrShow !== null}
        csrId={csrShow?.id ?? null}
        csrPem={csrShow?.csrPem ?? ""}
        onClose={() => setCsrShow(null)}
      />
      <CsrUploadCertDialog
        open={csrUpload !== null}
        cert={csrUpload}
        onClose={() => setCsrUpload(null)}
        onSubmitted={() => {
          refetchCerts();
          setCsrUpload(null);
        }}
      />
      <ConfirmDialog
        open={deletingCert !== null}
        title="Delete certificate"
        body={
          deletingCert
            ? `Delete cert #${deletingCert.id} (${deletingCert.hostname})?`
            : ""
        }
        confirmLabel="Delete"
        safety="dangerous"
        onClose={() => setDeletingCert(null)}
        onConfirm={async () => {
          if (!deletingCert) return;
          if ((await execute("/tls/certificates/delete", { id: deletingCert.id })) === null) return;
          refetchCerts();
          setDeletingCert(null);
        }}
      />
      <ConfirmDialog
        open={removingPolicy !== null}
        title="Clear policy"
        body={removingPolicy ? `Clear the policy for "${removingPolicy}"?` : ""}
        confirmLabel="Clear"
        safety="dangerous"
        onClose={() => setRemovingPolicy(null)}
        onConfirm={async () => {
          if (!removingPolicy) return;
          if ((await execute("/tls/policies/clear", { hostname: removingPolicy })) === null) return;
          refetchPolicies();
          setRemovingPolicy(null);
        }}
      />
    </Box>
  );
}

// ---------------------------------------------------------------------------
// Policies section
// ---------------------------------------------------------------------------

interface PoliciesSectionProps {
  policies: TlsPolicy[];
  loading: boolean;
  error: OiQueryError | null;
  onAdd: () => void;
  onClear: (hostname: string) => void;
}

function PoliciesSection({
  policies,
  loading,
  error,
  onAdd,
  onClear,
}: PoliciesSectionProps) {
  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", mb: 1, gap: 1 }}>
        <Typography variant="subtitle1" sx={{ fontWeight: 600, flexGrow: 1 }}>
          Per-domain policies
        </Typography>
        <OutlinedActionButton
          safety="write"
          size="small"
          startIcon={<AddIcon />}
          onClick={onAdd}
        >
          Bind domain
        </OutlinedActionButton>
      </Box>
      <Typography variant="caption" sx={{ color: "text.secondary", mb: 1, display: "block" }}>
        A policy pins its domains to one strategy. Domains absent here follow the
        default order, unless a site ingress pins them.
      </Typography>
      {error && <OiErrorAlert error={error} />}
      {loading && <CircularProgress size={20} />}
      {policies.length === 0 && (loading || error) ? null : policies.length === 0 ? (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          No policies.
        </Typography>
      ) : (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>Domain pattern</TableCell>
                <TableCell>Strategy</TableCell>
                <TableCell>DNS provider</TableCell>
                <TableCell>Updated</TableCell>
                <TableCell align="right" />
              </TableRow>
            </TableHead>
            <TableBody>
              {policies.map((p) => (
                <TableRow key={p.hostname} hover>
                  <TableCell sx={{ fontFamily: "monospace" }}>
                    {p.hostname}
                  </TableCell>
                  <TableCell>
                    <Chip
                      label={STRATEGY_LABEL[p.strategy]}
                      size="small"
                      color="primary"
                      variant="outlined"
                    />
                  </TableCell>
                  <TableCell
                    sx={{ fontFamily: p.dns_provider ? "monospace" : undefined, fontSize: "0.85rem" }}
                  >
                    {p.dns_provider ?? (p.strategy === "acme" ? "any" : "—")}
                  </TableCell>
                  <TableCell>
                    <Typography variant="caption" sx={{ color: "text.secondary" }}>
                      {formatUnixTime(p.updated_at)}
                    </Typography>
                  </TableCell>
                  <TableCell align="right">
                    <IconActionButton
                      safety="dangerous"
                      tooltip="Clear policy"
                      onClick={() => onClear(p.hostname)}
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
  );
}

// ---------------------------------------------------------------------------
// Manual / CSR-derived certificates section
// ---------------------------------------------------------------------------

interface ManualCertsSectionProps {
  certs: TlsCertificate[];
  loading: boolean;
  error: OiQueryError | null;
  onUpload: () => void;
  onDelete: (cert: TlsCertificate) => void;
  onGenerateCsr: () => void;
  onRenew: (cert: TlsCertificate) => void;
  onShowCsr: (id: number) => void;
  onUploadCsrCert: (cert: TlsCertificate) => void;
  onCancelCsr: (cert: TlsCertificate) => void;
}

function ManualCertsSection({
  certs,
  loading,
  error,
  onUpload,
  onDelete,
  onGenerateCsr,
  onRenew,
  onShowCsr,
  onUploadCsrCert,
  onCancelCsr,
}: ManualCertsSectionProps) {
  // spec: UI#certificates
  // Group the listing by the certificate's label (then newest expiry first
  // within a group).
  const sorted = [...certs].sort(
    (a, b) =>
      a.hostname.localeCompare(b.hostname) || (b.not_after ?? 0) - (a.not_after ?? 0),
  );
  const nowSecs = Math.floor(Date.now() / 1000);
  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", mb: 1, gap: 1 }}>
        <Typography variant="subtitle1" sx={{ fontWeight: 600, flexGrow: 1 }}>
          Stored certificates
        </Typography>
        <OutlinedActionButton
          safety="write"
          size="small"
          onClick={onGenerateCsr}
        >
          Generate CSR
        </OutlinedActionButton>
        <OutlinedActionButton
          safety="write"
          size="small"
          startIcon={<AddIcon />}
          onClick={onUpload}
        >
          Upload manual cert
        </OutlinedActionButton>
      </Box>
      <Typography variant="caption" sx={{ color: "text.secondary", mb: 1, display: "block" }}>
        Manually-uploaded and CSR-derived certificates. The runtime auto-binds each
        certificate to every domain its SAN list covers, so no per-domain
        configuration step is needed.
      </Typography>
      {error && <OiErrorAlert error={error} />}
      {loading && certs.length === 0 && <CircularProgress size={20} />}
      {certs.length === 0 ? (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          No manual or CSR-derived certificates stored.
        </Typography>
      ) : (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>#</TableCell>
                <TableCell>Primary SAN</TableCell>
                <TableCell>Origin</TableCell>
                <TableCell>State</TableCell>
                <TableCell>Issuer</TableCell>
                <TableCell>Serial</TableCell>
                <TableCell>Not after</TableCell>
                <TableCell align="right" />
              </TableRow>
            </TableHead>
            <TableBody>
              {sorted.map((c) => {
                const pending = c.state === "csr_pending";
                // spec: UI#certificates
                // Certificates within fourteen days of expiry are flagged.
                const expired = c.not_after !== null && c.not_after <= nowSecs;
                const expiringSoon =
                  !expired &&
                  c.not_after !== null &&
                  c.not_after - nowSecs <= 14 * 24 * 60 * 60;
                // spec: UI#certificates
                // Offered once the certificate is within the expiry window;
                // origin is already narrowed to manual and CSR by the caller.
                const renewable = c.state === "active" && (expired || expiringSoon);
                return (
                  <TableRow key={c.id} hover>
                    <TableCell sx={{ fontFamily: "monospace" }}>{c.id}</TableCell>
                    <TableCell sx={{ fontFamily: "monospace" }}>
                      {c.hostname}
                      {/* spec: UI#certificates */}
                      {/* Only worth showing where the request was for more
                          than the primary SAN, or something else; otherwise
                          it repeats it. */}
                      {c.requested_hostnames !== null &&
                        !(
                          c.requested_hostnames.length === 1 &&
                          c.requested_hostnames[0] === c.hostname
                        ) && (
                          <Typography
                            variant="caption"
                            sx={{ color: "text.secondary", display: "block" }}
                          >
                            requested {c.requested_hostnames.join(", ")}
                          </Typography>
                        )}
                      {/* spec: UI#certificates */}
                      {c.renews !== null && (
                        <Typography
                          variant="caption"
                          sx={{ color: "text.secondary", display: "block" }}
                        >
                          renews #{c.renews}
                        </Typography>
                      )}
                    </TableCell>
                    <TableCell>
                      <Chip label={c.origin} size="small" variant="outlined" />
                    </TableCell>
                    <TableCell>
                      <Stack direction="row" spacing={0.5} sx={{ alignItems: "center" }}>
                        <Chip
                          label={c.state}
                          size="small"
                          color={
                            c.state === "active"
                              ? "success"
                              : c.state === "failed"
                                ? "error"
                                : "default"
                          }
                          variant={c.state === "active" ? "filled" : "outlined"}
                        />
                        {c.self_signed && (
                          <Chip label="self-signed" size="small" color="warning" variant="outlined" />
                        )}
                        {/* spec: UI#certificates */}
                        {c.requested_not_covered !== null &&
                          c.requested_not_covered.length > 0 && (
                          <Chip
                            label={`not covered: ${c.requested_not_covered.join(", ")}`}
                            size="small"
                            color="warning"
                            variant="outlined"
                          />
                        )}
                        {expired && (
                          <Chip label="expired" size="small" color="error" />
                        )}
                        {expiringSoon && (
                          <Chip label="expires soon" size="small" color="warning" />
                        )}
                      </Stack>
                    </TableCell>
                    <TableCell sx={{ fontFamily: "monospace", fontSize: "0.8rem" }}>
                      {c.issuer ?? "—"}
                    </TableCell>
                    <TableCell sx={{ fontFamily: "monospace", fontSize: "0.8rem" }}>
                      {c.serial ?? "—"}
                    </TableCell>
                    <TableCell sx={{ fontSize: "0.85rem" }}>{formatUnixTime(c.not_after)}</TableCell>
                    <TableCell align="right">
                      {pending ? (
                        <>
                          <OutlinedActionButton
                            safety="read"
                            tooltip="Show CSR PEM again"
                            size="small"
                            onClick={() => onShowCsr(c.id)}
                          >
                            Show CSR
                          </OutlinedActionButton>
                          <OutlinedActionButton
                            safety="write"
                            tooltip="Upload signed cert"
                            size="small"
                            onClick={() => onUploadCsrCert(c)}
                          >
                            Upload cert
                          </OutlinedActionButton>
                          <IconActionButton
                            safety="dangerous"
                            tooltip="Cancel CSR (deletes the keypair)"
                            onClick={() => onCancelCsr(c)}
                          >
                            <DeleteOutlineIcon fontSize="small" />
                          </IconActionButton>
                        </>
                      ) : (
                        <>
                          {/* spec: UI#certificates */}
                          {c.pending_renewal !== null && (
                            <OutlinedActionButton
                              safety="read"
                              tooltip="Show the pending renewal's CSR"
                              size="small"
                              onClick={() => onShowCsr(c.pending_renewal!)}
                            >
                              Renewal #{c.pending_renewal}
                            </OutlinedActionButton>
                          )}
                          {renewable && c.pending_renewal === null && (
                            <OutlinedActionButton
                              safety="write"
                              tooltip="Generate a CSR renewing this certificate"
                              size="small"
                              onClick={() => onRenew(c)}
                            >
                              Renew
                            </OutlinedActionButton>
                          )}
                          <IconActionButton
                            safety="dangerous"
                            tooltip="Delete"
                            onClick={() => onDelete(c)}
                          >
                            <DeleteOutlineIcon fontSize="small" />
                          </IconActionButton>
                        </>
                      )}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </TableContainer>
      )}
    </Box>
  );
}

// ---------------------------------------------------------------------------
// Dialogs
// ---------------------------------------------------------------------------

interface SetPolicyDialogProps {
  providers: TlsDnsProvider[];
  onClose: () => void;
  onSubmitted: () => void;
}

const ANY_PROVIDER = "";

function zonesLabel(zones: string[] | null): string {
  if (zones === null) return "zones not read";
  return zones.length === 0 ? "no zones" : zones.join(", ");
}

function SetPolicyDialog({ providers, onClose, onSubmitted }: SetPolicyDialogProps) {
  const [hostname, setHostname] = useState("");
  // ACME DNS-01 can cover nothing without a DNS provider, so it is not the
  // starting choice when there is none.
  const [strategy, setStrategy] = useState<TlsPolicyStrategy>(
    providers.length === 0 ? "canopy" : "acme",
  );
  const [provider, setProvider] = useState(ANY_PROVIDER);
  const { execute, loading, error } = useOiAction();

  const trimmedHost = hostname.trim();

  const submit = async () => {
    const params: Record<string, unknown> = { hostname: trimmedHost, strategy };
    if (strategy === "acme" && provider !== ANY_PROVIDER) params.dns_provider = provider;
    if ((await execute("/tls/policies/set", params)) === null) return;
    onSubmitted();
  };

  return (
    <Dialog open onClose={loading ? undefined : onClose} fullWidth maxWidth="sm">
      <DialogTitle>Bind domain</DialogTitle>
      <DialogContent>
        <Stack spacing={2} sx={{ mt: 1 }}>
          <TextField
            label="Domain or wildcard"
            placeholder="e.g. example.com, *.example.com, *"
            value={hostname}
            onChange={(e) => setHostname(e.target.value)}
            fullWidth
            slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
            helperText="A wildcard covers subdomains at any depth; the most specific match wins."
          />
          {/* spec: UI#certificates */}
          <TextField
            select
            label="Strategy"
            value={strategy}
            onChange={(e) => setStrategy(e.target.value as TlsPolicyStrategy)}
            fullWidth
            helperText={TLS_MODE_HELP[strategy]}
          >
            {POLICY_STRATEGIES.map((s) => (
              <MenuItem key={s} value={s}>
                {STRATEGY_LABEL[s]}
              </MenuItem>
            ))}
          </TextField>
          {/* spec: UI#certificates */}
          {strategy === "acme" && (
            <TextField
              select
              label="DNS provider"
              value={provider}
              onChange={(e) => setProvider(e.target.value)}
              fullWidth
              slotProps={{
                inputLabel: { shrink: true },
                select: {
                  displayEmpty: true,
                  renderValue: (value) => {
                    const chosen = providers.find((p) => p.name === value);
                    return chosen
                      ? `${chosen.name} (${chosen.kind})`
                      : "Any that covers the domain";
                  },
                },
              }}
            >
              <MenuItem value={ANY_PROVIDER}>Any that covers the domain</MenuItem>
              {providers.map((p) => (
                <MenuItem key={p.name} value={p.name}>
                  <Box>
                    {p.name} ({p.kind})
                    <Typography
                      variant="caption"
                      sx={{ color: "text.secondary", display: "block" }}
                    >
                      {zonesLabel(p.zones)}
                    </Typography>
                  </Box>
                </MenuItem>
              ))}
            </TextField>
          )}
          {error && <OiErrorAlert error={error} />}
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose} disabled={loading}>
          Cancel
        </Button>
        <SolidActionButton
          safety="write"
          onClick={submit}
          disabled={trimmedHost.length === 0 || loading}
        >
          Save
        </SolidActionButton>
      </DialogActions>
    </Dialog>
  );
}

interface UploadManualCertDialogProps {
  open: boolean;
  onClose: () => void;
  onSubmitted: () => void;
}

function UploadManualCertDialog({
  open,
  onClose,
  onSubmitted,
}: UploadManualCertDialogProps) {
  const [certPem, setCertPem] = useState("");
  const [keyPem, setKeyPem] = useState("");
  const [note, setNote] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [result, setResult] = useState<
    { primary_san?: string; san_dns_names?: string[]; warnings: string[] } | null
  >(null);
  // Owned action state — keeps errors visible inside the dialog
  // rather than letting them propagate to the page-level toast that
  // sits behind the open modal.
  const { execute, error, clearError } = useOiAction();

  const reset = () => {
    setCertPem("");
    setKeyPem("");
    setNote("");
    setResult(null);
    clearError();
  };

  const close = () => {
    reset();
    onClose();
  };

  const valid = certPem.trim().length > 0 && keyPem.trim().length > 0;

  const submit = async () => {
    setSubmitting(true);
    try {
      const params: Record<string, unknown> = {
        cert_pem: certPem,
        key_pem: keyPem,
      };
      const trimmedNote = note.trim();
      if (trimmedNote.length > 0) params.note = trimmedNote;
      const r = (await execute("/tls/certificates/upload-manual", params)) as {
        primary_san?: string;
        san_dns_names?: string[];
        warnings?: string[];
      } | null;
      if (r !== null) {
        const warns = r.warnings ?? [];
        if (warns.length === 0) {
          reset();
          onSubmitted();
        } else {
          setResult({
            primary_san: r.primary_san,
            san_dns_names: r.san_dns_names,
            warnings: warns,
          });
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  const acceptAndClose = () => {
    reset();
    onSubmitted();
  };

  return (
    <Dialog open={open} onClose={close} fullWidth maxWidth="md">
      <DialogTitle>Upload manual certificate</DialogTitle>
      <DialogContent>
        <Stack spacing={2} sx={{ mt: 1 }}>
          {error && (
            <Alert severity="error" onClose={clearError}>
              {error.message}
            </Alert>
          )}
          <PemField
            label="Certificate PEM"
            placeholder="-----BEGIN CERTIFICATE-----..."
            accept=".pem,.crt,.cer"
            minRows={6}
            value={certPem}
            onChange={setCertPem}
            helperText="Paste, drop, or open a PEM file. Leaf cert plus optional intermediates. The runtime will auto-bind the cert to every hostname its SANs cover."
          />
          <PemField
            label="Private key PEM"
            placeholder="-----BEGIN PRIVATE KEY-----..."
            accept=".pem,.key"
            minRows={5}
            value={keyPem}
            onChange={setKeyPem}
            helperText="PKCS#8 PEM. Stored encrypted at rest; never returned by any operator endpoint."
          />
          <TextField
            label="Note (optional)"
            value={note}
            onChange={(e) => setNote(e.target.value)}
            fullWidth
          />
          {result && (
            <Alert severity="warning">
              Uploaded with warnings: {result.warnings.join(", ")}.
              {result.san_dns_names && result.san_dns_names.length > 0 && (
                <>
                  {" "}Will cover: {result.san_dns_names.join(", ")}.
                </>
              )}
            </Alert>
          )}
        </Stack>
      </DialogContent>
      <DialogActions>
        {result ? (
          <SolidActionButton safety="read" onClick={acceptAndClose}>
            OK
          </SolidActionButton>
        ) : (
          <>
            <Button onClick={close} disabled={submitting}>
              Cancel
            </Button>
            <SolidActionButton
              safety="write"
              onClick={submit}
              disabled={!valid || submitting}
            >
              Upload
            </SolidActionButton>
          </>
        )}
      </DialogActions>
    </Dialog>
  );
}

// ---------------------------------------------------------------------------
// PEM field helper (paste OR pick from disk)
// ---------------------------------------------------------------------------

interface PemFieldProps {
  label: string;
  placeholder: string;
  accept: string;
  minRows: number;
  value: string;
  onChange: (next: string) => void;
  helperText?: React.ReactNode;
}

function PemField({
  label,
  placeholder,
  accept,
  minRows,
  value,
  onChange,
  helperText,
}: PemFieldProps) {
  const inputId = `pem-file-${label.replace(/\s+/g, "-")}`;
  const handleFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    onChange(text);
    e.target.value = "";
  };
  return (
    <Box>
      <Box
        sx={{
          display: "flex",
          alignItems: "center",
          mb: 0.5,
          gap: 1,
        }}
      >
        <Typography variant="caption" sx={{ color: "text.secondary", flexGrow: 1 }}>
          {label}
        </Typography>
        <Button
          size="small"
          component="label"
          htmlFor={inputId}
          variant="outlined"
        >
          Open file…
          <input
            id={inputId}
            type="file"
            hidden
            accept={accept}
            onChange={handleFile}
          />
        </Button>
      </Box>
      <TextField
        placeholder={placeholder}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        fullWidth
        multiline
        minRows={minRows}
        slotProps={{
          htmlInput: { style: { fontFamily: "monospace", fontSize: "0.75rem" } },
        }}
        helperText={helperText}
      />
    </Box>
  );
}

// ---------------------------------------------------------------------------
// CSR dialogs
// ---------------------------------------------------------------------------

interface CsrBeginDialogProps {
  open: boolean;
  /** The certificate a renewal is begun for, or null for a fresh CSR. */
  renewing: TlsCertificate | null;
  onClose: () => void;
  onSubmitted: (result: TlsCsrBeginResponse) => void;
}

function CsrBeginDialog({ open, renewing, onClose, onSubmitted }: CsrBeginDialogProps) {
  const [hostnames, setHostnames] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const { execute, error, clearError } = useOiAction();
  const { data: hostnameView, error: hostnameViewError } =
    useOiQuery<TlsHostnamesResponse>("/tls/hostnames/list", {});
  const [edited, setEdited] = useState(false);
  const served = servedHostnames(hostnameView, renewing);

  // spec: UI#certificates
  // A renewal starts from the certificate's DNS subject alternative names and
  // the hostnames it currently serves, until the operator edits the list.
  const prefill = renewing
    ? [...new Set([...(renewing.san_dns_names ?? []), ...served])].join(", ")
    : "";
  useEffect(() => {
    if (open && !edited) setHostnames(prefill);
  }, [open, edited, prefill]);
  useEffect(() => {
    if (!open) setEdited(false);
  }, [open]);

  const names = hostnames.split(/[\s,]+/).filter((n) => n.length > 0);

  const close = () => {
    setHostnames("");
    clearError();
    onClose();
  };

  const submit = async () => {
    setSubmitting(true);
    try {
      const result = (await execute("/tls/certificates/csr/begin", {
        hostnames: names,
        ...(renewing !== null && { renews: renewing.id }),
      })) as TlsCsrBeginResponse | null;
      if (result !== null) {
        setHostnames("");
        onSubmitted(result);
      }
    } finally {
      setSubmitting(false);
    }
  };

  // A name the runtime will not take is refused by the runtime, which says
  // precisely what is wrong with it. The dialog only waits for something to
  // send.
  const valid = names.length > 0;

  return (
    <Dialog open={open} onClose={close} fullWidth maxWidth="sm">
      <DialogTitle>
        {renewing === null ? "Generate CSR" : `Renew certificate #${renewing.id}`}
      </DialogTitle>
      <DialogContent>
        <Stack spacing={2} sx={{ mt: 1 }}>
          {error && (
            <Alert severity="error" onClose={clearError}>
              {error.message}
            </Alert>
          )}
          {/* spec: UI#certificates */}
          <TextField
            autoFocus
            label="Hostnames"
            placeholder="e.g. app.example.com, *.example.com"
            value={hostnames}
            onChange={(e) => {
              setEdited(true);
              setHostnames(e.target.value);
            }}
            fullWidth
            multiline
            minRows={2}
            slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
            helperText="One or more hostnames, or *.suffix wildcards, separated by commas or spaces. The runtime generates an ECDSA P-384 keypair on the server; only the CSR is returned. Get the CSR signed by your CA, then come back to upload the signed cert."
          />
          {renewing !== null && hostnameViewError && <OiErrorAlert error={hostnameViewError} />}
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={close} disabled={submitting}>
          Cancel
        </Button>
        <SolidActionButton safety="write" onClick={submit} disabled={!valid || submitting}>
          Generate
        </SolidActionButton>
      </DialogActions>
    </Dialog>
  );
}

/** The ingress hostnames a certificate is currently serving. */
// spec: UI#certificates
function servedHostnames(
  view: TlsHostnamesResponse | null,
  cert: TlsCertificate | null,
): string[] {
  if (view === null || cert === null) return [];
  return view.hostnames.filter((h) => h.active_cert?.id === cert.id).map((h) => h.hostname);
}

interface CsrShowDialogProps {
  open: boolean;
  csrId: number | null;
  csrPem: string;
  onClose: () => void;
}

function CsrShowDialog({ open, csrId, csrPem, onClose }: CsrShowDialogProps) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(csrPem);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      // ignore
    }
  };
  const download = () => {
    const blob = new Blob([csrPem], { type: "application/pem-certificate-chain" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `csr-${csrId ?? "unknown"}.pem`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  };
  return (
    <Dialog open={open} onClose={onClose} fullWidth maxWidth="md">
      <DialogTitle>
        Pending CSR{csrId !== null ? ` #${csrId}` : ""}
      </DialogTitle>
      <DialogContent>
        <Stack spacing={2} sx={{ mt: 1 }}>
          <Alert severity="info">
            Send this CSR to your certificate authority. When you receive the signed
            certificate, upload it back to this row to transition it to active. The
            private key never leaves the runtime.
          </Alert>
          <TextField
            value={csrPem}
            multiline
            minRows={10}
            fullWidth
            slotProps={{
              htmlInput: {
                readOnly: true,
                style: { fontFamily: "monospace", fontSize: "0.75rem" },
              },
            }}
          />
          <Box sx={{ display: "flex", gap: 1, justifyContent: "flex-end" }}>
            <OutlinedActionButton safety="read" onClick={download}>
              Download
            </OutlinedActionButton>
            <OutlinedActionButton safety="read" onClick={copy}>
              {copied ? "Copied" : "Copy"}
            </OutlinedActionButton>
          </Box>
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>Close</Button>
      </DialogActions>
    </Dialog>
  );
}

interface CsrUploadCertDialogProps {
  open: boolean;
  cert: TlsCertificate | null;
  onClose: () => void;
  onSubmitted: () => void;
}

function CsrUploadCertDialog({
  open,
  cert,
  onClose,
  onSubmitted,
}: CsrUploadCertDialogProps) {
  const [certPem, setCertPem] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [warnings, setWarnings] = useState<string[] | null>(null);
  const { execute, error, clearError } = useOiAction();

  const reset = () => {
    setCertPem("");
    setWarnings(null);
    clearError();
  };

  const close = () => {
    reset();
    onClose();
  };

  const submit = async () => {
    if (!cert) return;
    setSubmitting(true);
    setWarnings(null);
    try {
      const result = (await execute("/tls/certificates/csr/upload-cert", {
        id: cert.id,
        cert_pem: certPem,
      })) as { warnings?: string[] } | null;
      if (result !== null) {
        const warns = result.warnings ?? [];
        if (warns.length > 0) {
          setWarnings(warns);
        } else {
          reset();
          onSubmitted();
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  const acceptAndClose = () => {
    reset();
    onSubmitted();
  };

  const valid = certPem.trim().length > 0;

  return (
    <Dialog open={open} onClose={close} fullWidth maxWidth="md">
      <DialogTitle>
        Upload signed cert{cert ? ` for ${cert.hostname} (#${cert.id})` : ""}
      </DialogTitle>
      <DialogContent>
        <Stack spacing={2} sx={{ mt: 1 }}>
          {error && (
            <Alert severity="error" onClose={clearError}>
              {error.message}
            </Alert>
          )}
          <PemField
            label="Signed certificate PEM"
            placeholder="-----BEGIN CERTIFICATE-----..."
            accept=".pem,.crt,.cer"
            minRows={8}
            value={certPem}
            onChange={setCertPem}
            helperText="The runtime checks this cert's public key matches the CSR's stored private key, and that it is valid. It binds to the domains its own SANs cover, which may not be the one you requested."
          />
          {warnings && (
            <Alert severity="warning">
              Uploaded with warnings: {warnings.join(", ")}.
            </Alert>
          )}
        </Stack>
      </DialogContent>
      <DialogActions>
        {warnings ? (
          <SolidActionButton safety="read" onClick={acceptAndClose}>
            OK
          </SolidActionButton>
        ) : (
          <>
            <Button onClick={close} disabled={submitting}>
              Cancel
            </Button>
            <SolidActionButton
              safety="write"
              onClick={submit}
              disabled={!valid || submitting}
            >
              Upload
            </SolidActionButton>
          </>
        )}
      </DialogActions>
    </Dialog>
  );
}

interface ConfirmDialogProps {
  open: boolean;
  title: string;
  body: string;
  confirmLabel: string;
  safety: "write" | "dangerous";
  onClose: () => void;
  onConfirm: () => void;
}

function ConfirmDialog({
  open,
  title,
  body,
  confirmLabel,
  safety,
  onClose,
  onConfirm,
}: ConfirmDialogProps) {
  return (
    <Dialog open={open} onClose={onClose} fullWidth maxWidth="sm">
      <DialogTitle>{title}</DialogTitle>
      <DialogContent>
        <Typography>{body}</Typography>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>Cancel</Button>
        <SolidActionButton safety={safety} onClick={onConfirm}>
          {confirmLabel}
        </SolidActionButton>
      </DialogActions>
    </Dialog>
  );
}
