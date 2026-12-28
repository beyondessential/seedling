import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Box,
  Chip,
  CircularProgress,
  Paper,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Tooltip,
  Typography,
} from "@mui/material";
import { useEffect } from "react";
import { IconActionButton } from "./ActionButton";
import { DeclaredBy } from "./DeclaredBy";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import { OiErrorAlert } from "./OiErrorAlert";
import { isProxyStrategy, STRATEGY_LABEL } from "../lib/strategies";
import type {
  TlsHostnameChain,
  TlsHostnameLastIssuance,
  TlsHostnamePin,
  TlsHostnameStatus,
  TlsHostnameView,
  TlsHostnamesResponse,
} from "../lib/types";

interface TlsHostnamesTableProps {
  /** Filter to a single app's TLS-terminating domains. */
  app?: string;
  /** Hide the "Declared by" column (useful when filtered to a single app). */
  hideDeclaredBy?: boolean;
  /** Override the section title shown above the table. */
  title?: string;
  /** Hide the section title entirely (for callers that render their own). */
  hideTitle?: boolean;
}

const STATUS_LABEL: Record<TlsHostnameStatus, string> = {
  active: "active",
  expired: "expired",
  error: "error",
  pending: "pending",
  blocked: "blocked",
  none: "none",
};

const STATUS_COLOR: Record<
  TlsHostnameStatus,
  "default" | "primary" | "success" | "warning" | "error"
> = {
  active: "success",
  expired: "error",
  error: "error",
  pending: "warning",
  blocked: "warning",
  none: "default",
};

function formatTime(unix: number | null): string {
  if (unix == null) return "—";
  return new Date(unix * 1000).toLocaleString();
}

function relative(unix: number, now: number): string {
  const dt = unix - now;
  const abs = Math.abs(dt);
  const fmt = (n: number, unit: string) =>
    `${dt < 0 ? "" : "in "}${n}${unit}${dt < 0 ? " ago" : ""}`;
  if (abs < 60) return fmt(abs, "s");
  if (abs < 3600) return fmt(Math.round(abs / 60), "m");
  if (abs < 86400) return fmt(Math.round(abs / 3600), "h");
  return fmt(Math.round(abs / 86400), "d");
}

/** The responsible strategy, and when it falls through to the next. */
function chainLabel(chain: TlsHostnameChain, now: number): string {
  const who = STRATEGY_LABEL[chain.responsible];
  const next = chain.strategies[chain.strategies.indexOf(chain.responsible) + 1];
  if (chain.fall_through_at == null || next === undefined) return who;
  return `${who}, then ${STRATEGY_LABEL[next]} ${relative(Math.max(chain.fall_through_at, now), now)}`;
}

function PinCaption({ view, pin }: { view: TlsHostnameView; pin: TlsHostnamePin }) {
  const name =
    pin.source === "policy"
      ? pin.pattern
      : // The view does not say which of several site ingresses pins the hostname.
        view.site_ingresses.length === 1
        ? view.site_ingresses[0]
        : undefined;
  return (
    <Typography variant="caption" sx={{ color: "text.secondary", display: "block" }}>
      Pinned by {pin.source === "policy" ? "policy" : "site ingress"}
      {name !== undefined && (
        <>
          {" "}
          <Box component="span" sx={{ fontFamily: "monospace" }}>
            {name}
          </Box>
        </>
      )}
    </Typography>
  );
}

function proxyIssuerLabel(issuer: string): string {
  if (issuer === "local") return "Caddy internal CA";
  return `Caddy ACME (${issuer})`;
}

function lastIssuanceLabel(
  last: TlsHostnameLastIssuance | null,
  now: number,
): { primary: string; secondary: string | null } {
  if (!last) return { primary: "—", secondary: null };
  const when = last.at
    ? `${formatTime(last.at)} (${relative(last.at, now)})`
    : null;
  if (last.kind === "manual") {
    return { primary: "manual upload", secondary: when };
  }
  if (last.kind === "csr") {
    return { primary: "CSR-derived", secondary: when };
  }
  if (last.kind === "tailscale") {
    return { primary: "Tailscale", secondary: when };
  }
  if (last.kind === "canopy") {
    return { primary: "Canopy", secondary: when };
  }
  if (last.kind === "proxy") {
    return { primary: proxyIssuerLabel(last.provider), secondary: when };
  }
  const provider = last.provider ?? "unknown provider";
  return { primary: `${STRATEGY_LABEL.acme} via ${provider}`, secondary: when };
}

function nextIssuanceLabel(view: TlsHostnameView, now: number): React.ReactNode {
  if (view.next_issuance_source === "immediate") return "queued";
  if (view.next_issuance_at == null) {
    if (view.chain && isProxyStrategy(view.chain.responsible)) return "controlled by Caddy";
    return "—";
  }
  if (view.next_issuance_source === "debounce") {
    // Last attempt failed; the runtime won't retry until this point.
    return `retry after ${relative(view.next_issuance_at, now)} (last attempt failed)`;
  }
  const when = relative(view.next_issuance_at, now);
  if (view.next_issuance_source === "ari") {
    return (
      <>
        {when}{" "}
        (
        <abbr title="ACME Renewal Information (RFC 9773): the issuing CA told us when to renew this cert.">
          ARI
        </abbr>
        )
      </>
    );
  }
  if (view.next_issuance_source === "fallback") {
    return `${when} (fallback)`;
  }
  return when;
}

export function TlsHostnamesTable({
  app,
  hideDeclaredBy,
  title,
  hideTitle,
}: TlsHostnamesTableProps) {
  const params = app ? { app } : {};
  const { data, loading, error, refetch, refetchInBackground } =
    useOiQuery<TlsHostnamesResponse>("/tls/hostnames/list", params);
  const { execute, error: actionError, clearError } = useOiAction();

  // Auto-refresh so newly-arriving attempts/blocks/cert state surface
  // without operator interaction. 5s feels live, is cheap.
  useEffect(() => {
    const t = setInterval(refetchInBackground, 5000);
    return () => clearInterval(t);
  }, [refetchInBackground]);

  const onRetry = async (hostname: string) => {
    clearError();
    if ((await execute("/tls/certificates/retry", { hostname })) === null) return;
    refetch();
  };

  const rows = data?.hostnames ?? [];
  const now = Math.floor(Date.now() / 1000);

  return (
    <Box>
      {!hideTitle && (
        <Typography variant="subtitle1" sx={{ fontWeight: 600, mb: 1 }}>
          {title ?? "Domains"}
        </Typography>
      )}
      {error && <OiErrorAlert error={error} />}
      {actionError && <OiErrorAlert error={actionError} />}
      {loading && rows.length === 0 && <CircularProgress size={20} />}
      {!loading && rows.length === 0 ? (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          No TLS-terminating ingress domains declared.
        </Typography>
      ) : (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>Domain</TableCell>
                {!hideDeclaredBy && <TableCell>Declared by</TableCell>}
                <TableCell>Status</TableCell>
                <TableCell>Last issued</TableCell>
                <TableCell>Next issuance</TableCell>
                <TableCell align="right" />
              </TableRow>
            </TableHead>
            <TableBody>
              {rows.map((row) => {
                const last = lastIssuanceLabel(row.last_issuance, now);
                // A retry starts a new cycle, which does nothing where the proxy
                // carries out every strategy in the chain.
                const canRetry =
                  row.chain === null || !row.chain.strategies.every(isProxyStrategy);
                const statusTooltip =
                  row.status === "error" && row.last_error
                    ? row.last_error
                    : row.status === "blocked" && row.retry_block?.reason
                      ? `Paused: ${row.retry_block.reason}`
                      : row.status === "blocked"
                        ? "Issuance is paused for this domain"
                        : row.status === null
                          ? "The runtime cannot tell whether a usable certificate is served"
                          : row.status === "pending" && row.force_retry_at
                            ? "Retry queued"
                            : "";
                return (
                  <TableRow key={row.hostname} hover>
                    <TableCell sx={{ fontFamily: "monospace" }}>
                      {row.hostname}
                    </TableCell>
                    {!hideDeclaredBy && (
                      <TableCell>
                        {/* spec: UI#certificates */}
                        <DeclaredBy apps={row.apps} siteIngresses={row.site_ingresses} />
                      </TableCell>
                    )}
                    <TableCell>
                      <Stack
                        direction="row"
                        spacing={0.5}
                        sx={{ alignItems: "center", flexWrap: "wrap" }}
                      >
                        <Tooltip title={statusTooltip}>
                          <Chip
                            label={row.status ? STATUS_LABEL[row.status] : "unknown"}
                            size="small"
                            color={row.status ? STATUS_COLOR[row.status] : "default"}
                            variant={
                              row.status === "active" ? "filled" : "outlined"
                            }
                          />
                        </Tooltip>
                        {row.active_cert?.self_signed && (
                          <Chip
                            label="self-signed"
                            size="small"
                            color="warning"
                            variant="outlined"
                          />
                        )}
                      </Stack>
                      {/* spec: UI#certificates */}
                      {row.chain && (
                        <Typography
                          variant="caption"
                          sx={{ color: "text.secondary", display: "block" }}
                        >
                          {chainLabel(row.chain, now)}
                        </Typography>
                      )}
                      {row.pin && <PinCaption view={row} pin={row.pin} />}
                    </TableCell>
                    <TableCell>
                      <Typography variant="body2">{last.primary}</Typography>
                      {last.secondary && (
                        <Typography
                          variant="caption"
                          sx={{ color: "text.secondary" }}
                        >
                          {last.secondary}
                        </Typography>
                      )}
                    </TableCell>
                    <TableCell>
                      <Typography variant="body2">
                        {nextIssuanceLabel(row, now)}
                      </Typography>
                      {row.active_cert?.not_after && (
                        <Typography
                          variant="caption"
                          sx={{ color: "text.secondary" }}
                        >
                          {row.active_cert.not_after < now ? "expired" : "expires"}{" "}
                          {relative(row.active_cert.not_after, now)}
                        </Typography>
                      )}
                    </TableCell>
                    <TableCell align="right">
                      {canRetry && (
                        <IconActionButton
                          safety="write"
                          tooltip="Renew now"
                          aria-label={`Renew now ${row.hostname}`}
                          onClick={() => onRetry(row.hostname)}
                        >
                          <RefreshIcon fontSize="small" />
                        </IconActionButton>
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
