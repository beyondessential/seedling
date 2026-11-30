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
  TableRow,
  Typography,
} from "@mui/material";
import type { ReactNode } from "react";
import { IconActionButton } from "../components/ActionButton";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useOiQuery } from "../hooks/useOi";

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

function SecretKey({ form }: { form: SecretKeyForm }) {
  if (form === "sealed") return <>Sealed to the TPM</>;
  return (
    <>
      <Chip label="unsealed" size="small" variant="outlined" color="warning" sx={{ mr: 1 }} />
      {form === "opted_out" ? (
        <>
          Started with <code>--without-tpm</code>
        </>
      ) : (
        "The host has no TPM"
      )}
    </>
  );
}

function Row({ label, mono, children }: { label: string; mono?: boolean; children: ReactNode }) {
  return (
    <TableRow>
      <TableCell sx={{ width: 140, color: "text.secondary" }}>{label}</TableCell>
      <TableCell sx={mono ? { fontFamily: "monospace" } : undefined}>{children}</TableCell>
    </TableRow>
  );
}

// spec: UI#operator-capabilities
export default function Host() {
  const { data, loading, error, refetch } = useOiQuery<ServerStatus>("/server/status", {});

  return (
    <Box sx={{ p: 3, maxWidth: 900, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Host
        </Typography>
        <IconActionButton safety="read" tooltip="Refresh" onClick={refetch} disabled={loading}>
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
    </Box>
  );
}
