import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Box,
  Chip,
  CircularProgress,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Typography,
} from "@mui/material";
import { type ReactNode, useState } from "react";
import { IconActionButton } from "../components/ActionButton";
import { CollapsibleSection } from "../components/CollapsibleSection";
import { HostMetrics } from "../components/HostMetrics";
import { MetricsSection } from "../components/MetricsSection";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useOiQuery } from "../hooks/useOi";
import { checkResult, checkResultColor } from "../lib/status";
import type { CheckInstance, CheckResult, HostCheck, HostFacts, HostStatus } from "../lib/types";

type SecretKeyForm = "sealed" | "unsealed" | "opted_out";

interface ServerStatus {
  hostname: string;
  version: string;
  uptime_secs: number;
  spki_fingerprint: string;
  secret_key: SecretKeyForm;
}

export function formatUptime(secs: number): string {
  const days = Math.floor(secs / 86400);
  const hours = Math.floor((secs % 86400) / 3600);
  const minutes = Math.floor((secs % 3600) / 60);
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${minutes}m`;
  if (minutes > 0) return `${minutes}m`;
  return `${secs}s`;
}

export function formatBytes(n: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = n;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return unit === 0 ? `${value} ${units[0]}` : `${value.toFixed(1)} ${units[unit]}`;
}

// A form this console does not know, from a newer or older daemon, says
// nothing about the TPM, so it reads as missing rather than as one of these.
function SecretKey({ form }: { form: SecretKeyForm }) {
  switch (form) {
    case "sealed":
      return <>Sealed to the TPM</>;
    case "unsealed":
      return (
        <>
          <Chip label="unsealed" size="small" variant="outlined" color="warning" sx={{ mr: 1 }} />
          The host has no TPM
        </>
      );
    case "opted_out":
      return (
        <>
          <Chip label="unsealed" size="small" variant="outlined" color="warning" sx={{ mr: 1 }} />
          Started with <code>--without-tpm</code>
        </>
      );
    default:
      return <>—</>;
  }
}

function Row({ label, mono, children }: { label: string; mono?: boolean; children: ReactNode }) {
  return (
    <TableRow>
      <TableCell sx={{ width: 140, color: "text.secondary" }}>{label}</TableCell>
      <TableCell sx={mono ? { fontFamily: "monospace" } : undefined}>{children}</TableCell>
    </TableRow>
  );
}

function ResultChip({ result }: { result: CheckResult | null }) {
  if (result === null) return <>—</>;
  return <Chip size="small" label={result} color={checkResultColor(result)} />;
}

function str(detail: Record<string, unknown> | undefined, member: string): string | undefined {
  const value = detail?.[member];
  return typeof value === "string" ? value : undefined;
}

function num(detail: Record<string, unknown> | undefined, member: string): number | undefined {
  const value = detail?.[member];
  return typeof value === "number" ? value : undefined;
}

// What an instance found, from its check's own detail members; a member it
// does not carry is not guessed at.
function instanceSummary(check: string, instance: CheckInstance): string {
  const detail = instance.detail;
  const used = num(detail, "percent_used");
  if (check === "disk_free" && used !== undefined) {
    const free = num(detail, "free_bytes");
    return free === undefined
      ? `${used}% used`
      : `${used}% used, ${formatBytes(free)} free`;
  }
  if (check === "inodes" && used !== undefined) return `${used}% used`;
  const why = str(detail, "reason") ?? str(detail, "error");
  if (why) return why;
  const metadata = num(detail, "metadata_pct");
  if (check === "btrfs" && metadata !== undefined) {
    return `metadata ${Math.round(metadata)}% used`;
  }
  return "—";
}

const monoCell = { fontFamily: "monospace" };

function CheckRows({ check }: { check: HostCheck }) {
  const instances = check.instances ? Object.entries(check.instances) : null;
  const reason = check.result !== "passed" ? str(check.detail, "reason") : undefined;
  return (
    <>
      <TableRow>
        <TableCell sx={monoCell}>{check.check}</TableCell>
        <TableCell>
          <ResultChip result={checkResult(check)} />
        </TableCell>
        {instances ? (
          <TableCell sx={{ color: "text.secondary" }}>
            {instances.length === 1 ? "1 filesystem" : `${instances.length} filesystems`}
          </TableCell>
        ) : (
          <TableCell title={reason}>{str(check.detail, "summary") ?? "—"}</TableCell>
        )}
      </TableRow>
      {instances
        ?.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
        .map(([key, instance]) => (
          <TableRow key={key}>
            <TableCell sx={{ ...monoCell, pl: 5 }} title={instance.label}>
              {key}
            </TableCell>
            <TableCell>
              <ResultChip result={instance.result} />
            </TableCell>
            <TableCell title={str(instance.detail, "reason")}>
              {instanceSummary(check.check, instance)}
            </TableCell>
          </TableRow>
        ))}
    </>
  );
}

function yesNo(value: boolean | undefined): string {
  return value === undefined ? "—" : value ? "yes" : "no";
}

function lines(values: string[] | undefined): ReactNode {
  if (values === undefined) return "—";
  if (values.length === 0) return "none";
  return values.map((v, i) => (
    <span key={i}>
      {i > 0 && <br />}
      {v}
    </span>
  ));
}

// spec: UI#operator-capabilities
function Facts({ facts }: { facts: HostFacts }) {
  const os = [facts.osName, facts.osVersion].filter(Boolean).join(" ");
  const publicAddresses = [facts.wanIpv4, facts.wanIpv6].filter((a): a is string => !!a);
  return (
    <TableContainer component={Paper} variant="outlined">
      <Table size="small">
        <TableBody>
          <Row label="Operating system">{os || "—"}</Row>
          <Row label="Kernel" mono>
            {facts.kernel ?? "—"}
          </Row>
          <Row label="Architecture" mono>
            {facts.arch ?? "—"}
          </Row>
          <Row label="Processors">{facts.cpuCores ?? "—"}</Row>
          <Row label="Memory">
            {facts.totalMemoryBytes === undefined ? "—" : formatBytes(facts.totalMemoryBytes)}
          </Row>
          <Row label="Time zone" mono>
            {facts.osTimezone ?? "—"}
          </Row>
          <Row label="Virtualisation" mono>
            {facts.virtualisation ?? "—"}
          </Row>
          <Row label="Host up">
            {facts.uptimeSecs === undefined ? "—" : formatUptime(facts.uptimeSecs)}
          </Row>
          <Row label="Filesystems" mono>
            {lines(facts.filesystems?.map((fs) => `${fs.mountpoint} ${fs.fsType}`))}
          </Row>
          <Row label="IPv4 egress">{yesNo(facts.ipv4)}</Row>
          <Row label="IPv6 egress">{yesNo(facts.ipv6)}</Row>
          <Row label="Network NAT64">{yesNo(facts.nat64)}</Row>
          <Row label="LAN addresses" mono>
            {lines(facts.lanIps)}
          </Row>
          <Row label="Public address" mono>
            {lines(publicAddresses.length > 0 ? publicAddresses : undefined)}
          </Row>
          {facts.instanceTags && (
            <Row label="Instance tags" mono>
              {lines(Object.entries(facts.instanceTags).map(([k, v]) => `${k}=${v}`))}
            </Row>
          )}
          <Row label="Munin">
            {facts.munin === undefined ? "—" : facts.munin ? "installed" : "not installed"}
          </Row>
        </TableBody>
      </Table>
    </TableContainer>
  );
}

// spec: UI#operator-capabilities
function Checks({ host }: { host: HostStatus }) {
  return (
    <CollapsibleSection
      title="Checks"
      variant="subtitle1"
      sx={{ mt: 4 }}
      action={
        <Typography variant="caption" sx={{ color: "text.secondary" }}>
          {host.checked_at
            ? `Checked ${new Date(host.checked_at).toLocaleString()}`
            : "Not checked yet"}
        </Typography>
      }
    >
      <TableContainer component={Paper} variant="outlined">
        <Table size="small">
          <TableHead>
            <TableRow>
              <TableCell>Check</TableCell>
              <TableCell>Result</TableCell>
              <TableCell>Summary</TableCell>
            </TableRow>
          </TableHead>
          <TableBody>
            {host.checks.length === 0 ? (
              <TableRow>
                <TableCell colSpan={3} align="center" sx={{ color: "text.secondary" }}>
                  No checks have run yet.
                </TableCell>
              </TableRow>
            ) : (
              host.checks.map((check) => <CheckRows key={check.check} check={check} />)
            )}
          </TableBody>
        </Table>
      </TableContainer>
    </CollapsibleSection>
  );
}

// spec: UI#operator-capabilities
function FactsSection({ host }: { host: HostStatus }) {
  return (
    <CollapsibleSection title="Facts" variant="subtitle1" sx={{ mt: 4 }}>
      {host.checked_at ? (
        <Facts facts={host.facts} />
      ) : (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          No facts determined yet.
        </Typography>
      )}
    </CollapsibleSection>
  );
}

// spec: UI#operator-capabilities
export default function Host() {
  const { data, loading, error, refetch } = useOiQuery<ServerStatus>("/server/status", {});
  const host = useOiQuery<HostStatus>("/server/host", {});
  const [metricsRefresh, setMetricsRefresh] = useState(0);
  const refresh = () => {
    refetch();
    host.refetch();
    setMetricsRefresh((n) => n + 1);
  };

  return (
    <Box sx={{ p: 3, maxWidth: 900, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Metrics
        </Typography>
        <IconActionButton
          safety="read"
          tooltip="Refresh"
          onClick={refresh}
          disabled={loading || host.loading}
        >
          <RefreshIcon />
        </IconActionButton>
      </Box>
      {error && <OiErrorAlert error={error} />}
      {loading && !data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {data && (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableBody>
              <Row label="Name" mono>
                {data.hostname || "—"}
              </Row>
              <Row label="Version" mono>
                {data.version}
              </Row>
              <Row label="Up">{formatUptime(data.uptime_secs)}</Row>
              <Row label="OI fingerprint" mono>
                {data.spki_fingerprint || "—"}
              </Row>
              <Row label="Secret key">
                <SecretKey form={data.secret_key} />
              </Row>
            </TableBody>
          </Table>
        </TableContainer>
      )}
      {host.error && <OiErrorAlert error={host.error} />}
      {host.data && <Checks host={host.data} />}
      <MetricsSection refreshKey={metricsRefresh} variant="subtitle1" sx={{ mt: 4 }}>
        <HostMetrics />
      </MetricsSection>
      {host.data && <FactsSection host={host.data} />}
    </Box>
  );
}
