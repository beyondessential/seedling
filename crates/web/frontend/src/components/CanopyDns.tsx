import {
  Box,
  Button,
  Chip,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  Paper,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableRow,
  TextField,
  Typography,
} from "@mui/material";
import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { OutlinedActionButton, SolidActionButton } from "./ActionButton";
import { OiErrorAlert } from "./OiErrorAlert";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import { formatRelative } from "../lib/relative";
import type {
  CanopyDnsName,
  CanopyDnsState,
  CanopyDnsStatus,
  CanopyDnsSuggestions,
  CanopyStatus,
  HostStatus,
} from "../lib/types";

/** How often the hostnames' states are read again while the view is open. */
const REFRESH_MS = 30_000;

/** How many accepted names the turn-off confirmation names. */
const NAMED_IN_CONFIRMATION = 5;

const STATE_COLOURS: Record<CanopyDnsState, "success" | "info" | "warning" | "default"> = {
  off: "default",
  withdrawing: "info",
  refused: "default",
  unavailable: "warning",
  pending: "info",
  publishing: "info",
  published: "success",
};

const tableSx = { "& tr:last-child td": { borderBottom: 0 } };
const monoSx = { fontFamily: "monospace" };
const mutedSx = { color: "text.secondary" };
const reasonSx = { fontFamily: "monospace", fontSize: "0.75rem", color: "text.secondary", mt: 0.25 };

/** The hostnames Canopy has accepted a registration of, or may have, in hostname order. */
// spec: CDNS#records
export function acceptedHostnames(dns: CanopyDnsStatus | null | undefined): string[] {
  return (dns?.names ?? [])
    .filter((n) => n.held)
    .map((n) => n.hostname)
    .sort();
}

function lastRequest(name: CanopyDnsName): string | null {
  const last = name.last_attempt;
  if (!last) return null;
  const verb =
    last.outcome === "accepted"
      ? last.withdrawal
        ? "withdrawn"
        : "accepted"
      : last.outcome === "refused"
        ? "refused"
        : "failed";
  return `${verb} ${formatRelative(last.at)}`;
}

/** The host's public address in `address`'s family, if known. */
function publicFor(address: string, host: HostStatus | null): string | undefined {
  return address.includes(":") ? host?.facts.wanIpv6 : host?.facts.wanIpv4;
}

// spec: UI#canopy-dns-names
export function CanopyDnsSection({
  dns,
  registration,
  onChanged,
  onPoll,
}: {
  dns: CanopyDnsStatus;
  registration: CanopyStatus["state"];
  onChanged: () => void;
  onPoll: () => void;
}) {
  const host = useOiQuery<HostStatus>("/server/host", {});
  const toggle = useOiAction();
  const saver = useOiAction();
  const suggester = useOiAction();
  const retrier = useOiAction();

  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [suggestions, setSuggestions] = useState<CanopyDnsSuggestions | null>(null);
  const [confirmingMove, setConfirmingMove] = useState(false);
  const [confirmingOff, setConfirmingOff] = useState(false);

  // spec: UI#canopy-dns-names
  useEffect(() => {
    const timer = setInterval(onPoll, REFRESH_MS);
    return () => clearInterval(timer);
  }, [onPoll]);

  const editTier = dns.enabled ? "dangerous" : "write";
  const accepted = acceptedHostnames(dns);

  const openEditor = async () => {
    setDraft(dns.addresses.map((a) => a.address).join("\n"));
    saver.clearError();
    setSuggestions(null);
    setEditing(true);
    const result = await suggester.execute("/canopy/dns/suggest", {});
    if (result !== null) setSuggestions(result as CanopyDnsSuggestions);
  };

  const draftAddresses = () =>
    draft
      .split(/[\s,]+/)
      .map((a) => a.trim())
      .filter((a) => a !== "");

  const save = async () => {
    setConfirmingMove(false);
    const result = await saver.execute("/canopy/dns/set", { addresses: draftAddresses() });
    if (result === null) return;
    setEditing(false);
    onChanged();
  };

  const requestSave = () => {
    if (dns.enabled) {
      setConfirmingMove(true);
      return;
    }
    void save();
  };

  const setEnabled = async (enabled: boolean) => {
    setConfirmingOff(false);
    if ((await toggle.execute("/canopy/dns/set", { enabled })) === null) return;
    onChanged();
  };

  const retry = async (hostname: string) => {
    if ((await retrier.execute("/canopy/dns/retry", { hostname })) === null) return;
    onChanged();
  };

  const others = accepted.length - NAMED_IN_CONFIRMATION;

  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1, mb: 1 }}>
        <Typography variant="subtitle1" sx={{ fontWeight: 600, flexGrow: 1 }}>
          DNS names
        </Typography>
        {dns.enabled ? (
          <OutlinedActionButton
            safety="dangerous"
            size="small"
            disabled={toggle.loading}
            onClick={() => {
              toggle.clearError();
              setConfirmingOff(true);
            }}
          >
            Turn off
          </OutlinedActionButton>
        ) : (
          <OutlinedActionButton
            safety="write"
            size="small"
            disabled={toggle.loading || dns.addresses.length === 0}
            onClick={() => void setEnabled(true)}
          >
            Turn on
          </OutlinedActionButton>
        )}
      </Box>

      {toggle.error && !confirmingOff && <OiErrorAlert error={toggle.error} />}
      {retrier.error && <OiErrorAlert error={retrier.error} />}
      {registration === "not_enrolled" && (
        <Typography variant="body2" sx={{ ...mutedSx, mb: 1 }}>
          Nothing is registered while this host is not enrolled.
        </Typography>
      )}
      {registration === "unreadable" && (
        <Typography variant="body2" sx={{ ...mutedSx, mb: 1 }}>
          DNS requests are held while the registration cannot be read.
        </Typography>
      )}

      <Paper variant="outlined" sx={{ p: 2, mb: 2 }}>
        <Box sx={{ display: "flex", alignItems: "flex-start", gap: 2 }}>
          <Box sx={{ flexGrow: 1 }}>
            <Typography variant="caption" sx={mutedSx}>
              Addresses
            </Typography>
            {dns.addresses.length === 0 ? (
              <Typography variant="body2" sx={mutedSx}>
                None set
              </Typography>
            ) : (
              dns.addresses.map((a) => {
                const publicAddress = publicFor(a.address, host.data);
                return (
                  <Box key={a.address} sx={{ ...monoSx, display: "flex", alignItems: "center", gap: 1 }}>
                    {a.address}
                    {a.mismatched && (
                      <Chip
                        size="small"
                        variant="outlined"
                        color="warning"
                        label={publicAddress ? `public address is ${publicAddress}` : "mismatched"}
                      />
                    )}
                  </Box>
                );
              })
            )}
          </Box>
          <OutlinedActionButton safety={editTier} size="small" onClick={() => void openEditor()}>
            Edit
          </OutlinedActionButton>
        </Box>
      </Paper>

      <Paper variant="outlined" sx={{ overflowX: "auto" }}>
        {dns.names.length === 0 ? (
          <Typography variant="body2" sx={{ ...mutedSx, p: 2 }}>
            No app declares a hostname to publish.
          </Typography>
        ) : (
          <Table size="small" sx={tableSx}>
            <TableHead>
              <TableRow>
                <TableCell>Hostname</TableCell>
                <TableCell>Apps</TableCell>
                <TableCell>State</TableCell>
                <TableCell>Accepted addresses</TableCell>
                <TableCell>Last request</TableCell>
              </TableRow>
            </TableHead>
            <TableBody>
              {dns.names.map((n) => {
                const last = lastRequest(n);
                const reason =
                  n.state === "refused" || n.state === "unavailable"
                    ? n.last_attempt?.reason
                    : null;
                return (
                  <TableRow key={n.hostname}>
                    <TableCell sx={monoSx}>{n.hostname}</TableCell>
                    <TableCell>
                      {n.apps.length === 0 ? (
                        <Box component="span" sx={mutedSx}>
                          none
                        </Box>
                      ) : (
                        <Stack direction="row" spacing={0.5}>
                          {n.apps.map((app) => (
                            <Chip
                              key={app}
                              size="small"
                              variant="outlined"
                              label={app}
                              component={Link}
                              to={`/apps/${app}`}
                              clickable
                            />
                          ))}
                        </Stack>
                      )}
                    </TableCell>
                    <TableCell>
                      <Chip size="small" color={STATE_COLOURS[n.state]} label={n.state} />
                      {reason && <Box sx={reasonSx}>{reason}</Box>}
                    </TableCell>
                    <TableCell sx={n.accepted ? monoSx : mutedSx}>
                      {n.accepted
                        ? n.accepted.addresses.map((a) => <div key={a}>{a}</div>)
                        : "none"}
                    </TableCell>
                    <TableCell sx={last ? undefined : mutedSx}>
                      {last ?? "none"}
                      {n.next_attempt && (
                        <>
                          <Typography variant="caption" component="div" sx={mutedSx}>
                            next after {new Date(n.next_attempt).toLocaleTimeString()}
                          </Typography>
                          <OutlinedActionButton
                            safety="write"
                            size="small"
                            disabled={retrier.loading}
                            onClick={() => void retry(n.hostname)}
                          >
                            Retry
                          </OutlinedActionButton>
                        </>
                      )}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        )}
      </Paper>

      <Dialog
        open={editing}
        onClose={saver.loading ? undefined : () => setEditing(false)}
        fullWidth
        maxWidth="xs"
      >
        <DialogTitle>DNS addresses</DialogTitle>
        <DialogContent>
          <Stack spacing={2} sx={{ mt: 1 }}>
            <TextField
              label="Addresses"
              fullWidth
              multiline
              minRows={3}
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              helperText="One per line"
              slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
            />
            <Box>
              <Typography variant="caption" sx={mutedSx}>
                Suggested
              </Typography>
              {suggester.error && <OiErrorAlert error={suggester.error} />}
              <Table size="small" sx={tableSx}>
                <TableBody>
                  {(
                    [
                      ["Public", suggestions?.public],
                      ["Local", suggestions?.local],
                    ] as const
                  ).map(([label, list]) => (
                    <TableRow key={label}>
                      <TableCell sx={{ width: 64 }}>{label}</TableCell>
                      <TableCell sx={list && list.length > 0 ? monoSx : mutedSx}>
                        {list === undefined ? "…" : list.length > 0 ? list.join(", ") : "none known"}
                      </TableCell>
                      <TableCell sx={{ textAlign: "right" }}>
                        <Button
                          size="small"
                          disabled={!list || list.length === 0}
                          onClick={() => setDraft((list ?? []).join("\n"))}
                        >
                          Use
                        </Button>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </Box>
            {saver.error && <OiErrorAlert error={saver.error} />}
          </Stack>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setEditing(false)} disabled={saver.loading}>
            Cancel
          </Button>
          <SolidActionButton safety={editTier} disabled={saver.loading} onClick={requestSave}>
            Save
          </SolidActionButton>
        </DialogActions>
      </Dialog>

      <Dialog open={confirmingMove} onClose={() => setConfirmingMove(false)} fullWidth maxWidth="xs">
        <DialogTitle>Move DNS names?</DialogTitle>
        <DialogContent>
          <Typography>
            {accepted.length > 0
              ? "This host's accepted names will move to the new addresses."
              : "No name is accepted yet, so none moves."}
          </Typography>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setConfirmingMove(false)}>Cancel</Button>
          <SolidActionButton safety="dangerous" disabled={saver.loading} onClick={() => void save()}>
            Save
          </SolidActionButton>
        </DialogActions>
      </Dialog>

      <Dialog
        open={confirmingOff}
        onClose={toggle.loading ? undefined : () => setConfirmingOff(false)}
        fullWidth
        maxWidth="xs"
      >
        <DialogTitle>Turn off DNS publishing?</DialogTitle>
        <DialogContent>
          {accepted.length === 0 ? (
            <Typography>No name is accepted, so none is withdrawn.</Typography>
          ) : (
            <>
              <Typography sx={{ mb: 1.5 }}>
                This host&apos;s DNS names will be withdrawn from Canopy, which will stop
                publishing them.
              </Typography>
              <Box component="ul" sx={{ m: 0, pl: 2.5 }}>
                {accepted.slice(0, NAMED_IN_CONFIRMATION).map((h) => (
                  <Typography key={h} component="li" variant="body2" sx={monoSx}>
                    {h}
                  </Typography>
                ))}
              </Box>
              <Typography sx={{ mt: 0.5 }}>
                {others > 0
                  ? `and ${others} ${others === 1 ? "other" : "others"} will no longer resolve in public DNS, unless something other than Canopy publishes them.`
                  : "They will no longer resolve in public DNS, unless something other than Canopy publishes them."}
              </Typography>
            </>
          )}
          {toggle.error && <OiErrorAlert error={toggle.error} />}
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setConfirmingOff(false)} disabled={toggle.loading}>
            Cancel
          </Button>
          <SolidActionButton
            safety="dangerous"
            disabled={toggle.loading}
            onClick={() => void setEnabled(false)}
          >
            Turn off
          </SolidActionButton>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
