import ContentCopyIcon from "@mui/icons-material/ContentCopy";
import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Box,
  Button,
  Chip,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  InputAdornment,
  Paper,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableRow,
  TextField,
  Typography,
} from "@mui/material";
import { useCallback, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import {
  IconActionButton,
  OutlinedActionButton,
  SolidActionButton,
} from "../components/ActionButton";
import { CanopyDnsSection, acceptedHostnames } from "../components/CanopyDns";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useEventRefresh } from "../hooks/useEventRefresh";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import type {
  CanopyDnsStatus,
  CanopyExport,
  CanopyReportOutcome,
  CanopyStatus,
  SeedlingEvent,
} from "../lib/types";

const STATE_CHIPS: Record<
  CanopyStatus["state"],
  { label: string; color: "success" | "default" | "error" }
> = {
  enrolled: { label: "enrolled", color: "success" },
  not_enrolled: { label: "not enrolled", color: "default" },
  unreadable: { label: "unreadable", color: "error" },
};

const CANOPY_EVENTS = new Set(["CanopyEnrolled", "CanopyUnenrolled"]);
const DNS_EVENTS = new Set(["CanopyEnrolled", "CanopyUnenrolled", "CanopyDnsChanged"]);

/** What a deregistration leaves of the names published, when any are. */
// spec: UI#canopy
const STAYS_PUBLISHED =
  "This host's accepted DNS names stay published in Canopy, and this host will neither refresh nor withdraw them.";

type FormKind = "enrol" | "import";

const FORMS: Record<
  FormKind,
  { title: string; field: string; param: string; method: string; verb: string }
> = {
  enrol: {
    title: "Enrol in Canopy",
    field: "Enrolment ticket",
    param: "ticket",
    method: "/canopy/enrol",
    verb: "Enrol",
  },
  import: {
    title: "Import a registration",
    field: "Export",
    param: "export",
    method: "/canopy/import",
    verb: "Import",
  },
};

const tableSx = { "& tr:last-child td": { borderBottom: 0 } };
const keyCellSx = { width: 140 };
const monoSx = { fontFamily: "monospace" };

function formatTime(at: string | null): string {
  return at ? new Date(at).toLocaleString() : "—";
}

// spec: UI#canopy
function ReportRows({
  label,
  outcome,
}: {
  label: string;
  outcome: CanopyReportOutcome | null | undefined;
}) {
  return (
    <>
      <TableRow>
        <TableCell sx={keyCellSx}>{label}</TableCell>
        <TableCell>
          {outcome ? (
            <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
              <Chip
                size="small"
                label={outcome.ok ? "ok" : "failed"}
                color={outcome.ok ? "success" : "error"}
              />
              <span>{formatTime(outcome.at)}</span>
            </Box>
          ) : (
            "—"
          )}
        </TableCell>
      </TableRow>
      {outcome?.error && (
        <TableRow>
          <TableCell>Error</TableCell>
          <TableCell sx={monoSx}>{outcome.error}</TableCell>
        </TableRow>
      )}
    </>
  );
}

function SectionHeading({ children }: { children: ReactNode }) {
  return (
    <Typography variant="subtitle1" sx={{ fontWeight: 600, flexGrow: 1 }}>
      {children}
    </Typography>
  );
}

// spec: UI#canopy
export default function Canopy() {
  const { data, loading, error, refetch } = useOiQuery<CanopyStatus>(
    "/canopy/status",
    {},
  );
  const matchCanopy = useCallback(
    (ev: SeedlingEvent) => CANOPY_EVENTS.has(ev.type),
    [],
  );
  useEventRefresh(refetch, matchCanopy);
  const dns = useOiQuery<CanopyDnsStatus>("/canopy/dns/status", {});
  const matchDns = useCallback((ev: SeedlingEvent) => DNS_EVENTS.has(ev.type), []);
  // spec: UI#canopy-dns-names
  useEventRefresh(dns.refetch, matchDns);
  const keepsNames = acceptedHostnames(dns.data).length > 0;

  const form = useOiAction();
  const unenrol = useOiAction();
  const exporter = useOiAction();

  const [formKind, setFormKind] = useState<FormKind | null>(null);
  const [blob, setBlob] = useState("");
  const [passphrase, setPassphrase] = useState("");
  const [replacing, setReplacing] = useState(false);
  const [unenrolling, setUnenrolling] = useState(false);
  // Held only in this component's state, so the passphrase is gone once the
  // operator leaves the view.
  const [exported, setExported] = useState<CanopyExport | null>(null);

  // A registration the host holds, read or not, is replaced by enrolling or
  // importing, and can be discarded by unenrolling.
  const holdsRegistration = !!data && data.state !== "not_enrolled";
  const replaceTier = holdsRegistration ? "dangerous" : "write";

  const openForm = (kind: FormKind) => {
    setBlob("");
    setPassphrase("");
    form.clearError();
    setFormKind(kind);
  };

  const closeForm = () => {
    setFormKind(null);
    setReplacing(false);
    setBlob("");
    setPassphrase("");
  };

  const submitForm = async () => {
    if (formKind === null) return;
    const spec = FORMS[formKind];
    setReplacing(false);
    const result = await form.execute(spec.method, {
      [spec.param]: blob.trim(),
      passphrase,
    });
    if (result === null) return;
    closeForm();
    refetch();
  };

  const requestSubmit = () => {
    if (holdsRegistration) {
      setReplacing(true);
      return;
    }
    void submitForm();
  };

  const submitUnenrol = async () => {
    if ((await unenrol.execute("/canopy/unenrol", {})) === null) return;
    setUnenrolling(false);
    refetch();
  };

  const runExport = async () => {
    const result = await exporter.execute("/canopy/export", {});
    if (result === null) return;
    setExported(result as CanopyExport);
  };

  const formSpec = formKind === null ? null : FORMS[formKind];

  return (
    <Box sx={{ p: 3, maxWidth: 900, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Canopy
        </Typography>
        <IconActionButton
          safety="read"
          tooltip="Refresh"
          onClick={() => {
            refetch();
            dns.refetch();
          }}
          disabled={loading}
        >
          <RefreshIcon />
        </IconActionButton>
        <OutlinedActionButton
          safety={replaceTier}
          size="small"
          disabled={!data}
          onClick={() => openForm("import")}
        >
          Import
        </OutlinedActionButton>
        <SolidActionButton
          safety={replaceTier}
          size="small"
          disabled={!data}
          onClick={() => openForm("enrol")}
        >
          Enrol
        </SolidActionButton>
      </Box>

      {error && <OiErrorAlert error={error} />}
      {exporter.error && <OiErrorAlert error={exporter.error} />}
      {loading && !data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}

      {data && (
        <Stack spacing={4}>
          <Box>
            <Box sx={{ display: "flex", alignItems: "center", gap: 1, mb: 1 }}>
              <SectionHeading>Registration</SectionHeading>
              <Chip size="small" {...STATE_CHIPS[data.state]} />
            </Box>
            <Paper variant="outlined" sx={{ p: 2 }}>
              {data.state === "enrolled" ? (
                <Box sx={{ display: "flex", alignItems: "flex-start", gap: 2 }}>
                  <Box sx={{ flexGrow: 1, minWidth: 0 }}>
                    <Table size="small" sx={tableSx}>
                      <TableBody>
                        <TableRow>
                          <TableCell sx={keyCellSx}>Server</TableCell>
                          <TableCell sx={monoSx}>{data.server_id}</TableCell>
                        </TableRow>
                        <TableRow>
                          <TableCell>Canopy API</TableCell>
                          <TableCell sx={monoSx}>{data.api_url}</TableCell>
                        </TableRow>
                        <TableRow>
                          <TableCell>Enrolled</TableCell>
                          <TableCell>{formatTime(data.enrolled_at)}</TableCell>
                        </TableRow>
                        <TableRow>
                          <TableCell>Last contact</TableCell>
                          <TableCell>{formatTime(data.last_contact)}</TableCell>
                        </TableRow>
                      </TableBody>
                    </Table>
                  </Box>
                  <Stack spacing={1}>
                    <OutlinedActionButton
                      safety="dangerous"
                      size="small"
                      disabled={exporter.loading}
                      onClick={runExport}
                    >
                      Export
                    </OutlinedActionButton>
                    <OutlinedActionButton
                      safety="dangerous"
                      size="small"
                      onClick={() => {
                        unenrol.clearError();
                        setUnenrolling(true);
                      }}
                    >
                      Unenrol
                    </OutlinedActionButton>
                  </Stack>
                </Box>
              ) : data.state === "unreadable" ? (
                <Box sx={{ display: "flex", alignItems: "center", gap: 2 }}>
                  <Typography variant="body2" sx={{ flexGrow: 1 }}>
                    This host holds a registration that cannot be read.
                  </Typography>
                  <OutlinedActionButton
                    safety="dangerous"
                    size="small"
                    onClick={() => {
                      unenrol.clearError();
                      setUnenrolling(true);
                    }}
                  >
                    Unenrol
                  </OutlinedActionButton>
                </Box>
              ) : (
                <Typography variant="body2" sx={{ color: "text.secondary" }}>
                  Canopy features are off until this host is enrolled.
                </Typography>
              )}
            </Paper>
          </Box>

          <Box>
            <Box sx={{ mb: 1 }}>
              <SectionHeading>Reporting</SectionHeading>
            </Box>
            <Paper variant="outlined" sx={{ p: 2 }}>
              <Table size="small" sx={tableSx}>
                <TableBody>
                  <ReportRows label="Seedling report" outcome={data.last_reports?.seedling} />
                  <ReportRows label="Host report" outcome={data.last_reports?.host} />
                  {Object.entries(data.last_reports?.sources ?? {}).map(([source, outcome]) => (
                    <ReportRows key={source} label={`Report for ${source}`} outcome={outcome} />
                  ))}
                </TableBody>
              </Table>
            </Paper>
          </Box>

          <Box>
            <Box sx={{ mb: 1 }}>
              <SectionHeading>Applications</SectionHeading>
            </Box>
            <Paper variant="outlined" sx={{ p: 2 }}>
              {data.applications.length > 0 ? (
                <Table size="small" sx={tableSx}>
                  <TableBody>
                    {data.applications.map((a) => (
                      <TableRow key={a.key}>
                        <TableCell sx={{ width: 240 }}>
                          <Link to={`/apps/${a.app}`}>{a.app}</Link>
                        </TableCell>
                        <TableCell sx={monoSx}>{a.type}</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              ) : (
                <Typography variant="body2" sx={{ color: "text.secondary" }}>
                  No apps rely on Canopy.
                </Typography>
              )}
            </Paper>
          </Box>

          {dns.error && <OiErrorAlert error={dns.error} />}
          {dns.data && (
            <CanopyDnsSection
              dns={dns.data}
              registration={data.state}
              onChanged={dns.refetch}
              onPoll={dns.refetchInBackground}
            />
          )}
        </Stack>
      )}

      <Dialog
        open={formSpec !== null}
        onClose={form.loading ? undefined : closeForm}
        fullWidth
        maxWidth="sm"
      >
        {formSpec && (
          <>
            <DialogTitle>{formSpec.title}</DialogTitle>
            <DialogContent>
              <Stack spacing={2} sx={{ mt: 1 }}>
                <TextField
                  label={formSpec.field}
                  fullWidth
                  multiline
                  minRows={4}
                  value={blob}
                  onChange={(e) => setBlob(e.target.value)}
                  slotProps={{
                    htmlInput: { style: { fontFamily: "monospace", fontSize: "0.75rem" } },
                  }}
                />
                <TextField
                  label="Passphrase"
                  type="password"
                  autoComplete="off"
                  fullWidth
                  value={passphrase}
                  onChange={(e) => setPassphrase(e.target.value)}
                />
                {form.error && <OiErrorAlert error={form.error} />}
              </Stack>
            </DialogContent>
            <DialogActions>
              <Button onClick={closeForm} disabled={form.loading}>
                Cancel
              </Button>
              <SolidActionButton
                safety={replaceTier}
                disabled={form.loading || blob.trim() === "" || passphrase === ""}
                onClick={requestSubmit}
              >
                {formSpec.verb}
              </SolidActionButton>
            </DialogActions>
          </>
        )}
      </Dialog>

      <Dialog
        open={replacing}
        onClose={() => setReplacing(false)}
        fullWidth
        maxWidth="xs"
      >
        <DialogTitle>Replace this host&apos;s enrolment?</DialogTitle>
        <DialogContent>
          {data?.state === "unreadable" ? (
            <Typography>
              This replaces the registration this host holds, which cannot be read.
            </Typography>
          ) : (
            <Typography>
              This replaces the registration for server{" "}
              <Box component="span" sx={monoSx}>
                {data?.server_id}
              </Box>
              .
            </Typography>
          )}
          {keepsNames && <Typography sx={{ mt: 1.5 }}>{STAYS_PUBLISHED}</Typography>}
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setReplacing(false)}>Cancel</Button>
          <SolidActionButton
            safety="dangerous"
            onClick={() => void submitForm()}
            disabled={form.loading}
          >
            {formSpec?.verb}
          </SolidActionButton>
        </DialogActions>
      </Dialog>

      <Dialog
        open={unenrolling}
        onClose={unenrol.loading ? undefined : () => setUnenrolling(false)}
        fullWidth
        maxWidth="xs"
      >
        <DialogTitle>Unenrol this host?</DialogTitle>
        <DialogContent>
          <Stack spacing={2}>
            <Typography>
              Apps relying on Canopy will be faulted, and no certificate will be
              obtained or renewed through Canopy until the host is enrolled again.
            </Typography>
            {keepsNames && <Typography>{STAYS_PUBLISHED}</Typography>}
            {unenrol.error && <OiErrorAlert error={unenrol.error} />}
          </Stack>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setUnenrolling(false)} disabled={unenrol.loading}>
            Cancel
          </Button>
          <SolidActionButton
            safety="dangerous"
            disabled={unenrol.loading}
            onClick={submitUnenrol}
          >
            Unenrol
          </SolidActionButton>
        </DialogActions>
      </Dialog>

      <Dialog
        open={exported !== null}
        onClose={() => setExported(null)}
        fullWidth
        maxWidth="sm"
      >
        <DialogTitle>Registration export</DialogTitle>
        <DialogContent>
          {exported && (
            <Stack spacing={2} sx={{ mt: 1 }}>
              <CopyField label="Passphrase" value={exported.passphrase} />
              <CopyField label="Export" value={exported.export} multiline />
              <Typography variant="caption" sx={{ color: "text.secondary" }}>
                Send these to the other host by separate channels.
              </Typography>
            </Stack>
          )}
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setExported(null)}>Close</Button>
        </DialogActions>
      </Dialog>
    </Box>
  );
}

function CopyField({
  label,
  value,
  multiline,
}: {
  label: string;
  value: string;
  multiline?: boolean;
}) {
  const copy = () => {
    // The value stays on screen to select by hand if the clipboard refuses.
    navigator.clipboard.writeText(value).catch(() => undefined);
  };
  return (
    <TextField
      label={label}
      value={value}
      fullWidth
      multiline={multiline}
      minRows={multiline ? 4 : undefined}
      slotProps={{
        htmlInput: {
          readOnly: true,
          style: { fontFamily: "monospace", fontSize: multiline ? "0.75rem" : undefined },
        },
        input: {
          endAdornment: (
            <InputAdornment position="end" sx={multiline ? { alignSelf: "flex-start", mt: 1 } : undefined}>
              <IconActionButton
                safety="read"
                tooltip="Copy"
                aria-label={`Copy ${label.toLowerCase()}`}
                onClick={copy}
              >
                <ContentCopyIcon fontSize="small" />
              </IconActionButton>
            </InputAdornment>
          ),
        },
      }}
    />
  );
}
