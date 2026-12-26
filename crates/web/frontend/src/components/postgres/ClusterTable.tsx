import {
  Box,
  Chip,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Tooltip,
} from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import {
  awaitingRestart,
  behind,
  connectionsText,
  deletesWithMappings,
  heldLostWith,
  versionText,
} from "../../lib/postgres";
import { formatRelative } from "../../lib/relative";
import type { PostgresCluster, PostgresClusterState } from "../../lib/types";
import { OutlinedActionButton } from "../ActionButton";
import { ConfirmDialog } from "../ConfirmDialog";
import { EditClusterDialog } from "./ClusterDialogs";

const STATE_COLOURS: Record<PostgresClusterState, "success" | "warning" | "error" | "default"> = {
  running: "success",
  starting: "warning",
  stopped: "default",
  failed: "error",
  unknown: "default",
};

/** The cluster's last successful backup, and that a run is under way. */
// spec: UI#postgres
function LastBackup({ cluster }: { cluster: PostgresCluster }) {
  const { last_success, running } = cluster.backup;
  return (
    <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
      <span>{last_success ? formatRelative(last_success) : "—"}</span>
      {running && <Chip size="small" color="primary" label="running" />}
    </Box>
  );
}

// spec: UI#postgres
function ClusterVersion({ cluster }: { cluster: PostgresCluster }) {
  const late = behind(cluster);
  return (
    <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
      <span>{versionText(cluster)}</span>
      {late.known && late.by !== null && (
        <Chip size="small" color="warning" variant="outlined" label={`behind ${late.by}`} />
      )}
      {!late.known && (
        <Tooltip title="The runtime cannot tell whether this cluster is behind the host catalog">
          <Chip size="small" variant="outlined" label="behind: unknown" />
        </Tooltip>
      )}
    </Box>
  );
}

// spec: UI#postgres
function ClusterStateCell({ cluster }: { cluster: PostgresCluster }) {
  const waiting = awaitingRestart(cluster);
  return (
    <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
      <Chip size="small" color={STATE_COLOURS[cluster.state]} label={cluster.state} />
      {waiting.known && waiting.waiting && (
        <Tooltip
          title={[
            ...waiting.what.settings.map((s) => `setting ${s}`),
            ...waiting.what.extensions.map((e) => `extension ${e}`),
            ...(waiting.what.shared_memory === true ? ["shared memory"] : []),
            ...(waiting.what.shared_memory === null ? ["shared memory: unknown"] : []),
          ].join(", ")}
        >
          <Chip size="small" color="warning" variant="outlined" label="awaiting restart" />
        </Tooltip>
      )}
      {!waiting.known && (
        <Tooltip title="The runtime cannot tell what waits for a restart">
          <Chip size="small" variant="outlined" label="restart: unknown" />
        </Tooltip>
      )}
    </Box>
  );
}

type ClusterDialog = "edit" | "restart" | "delete";

/** The controls on a cluster's row. The upgrade, back-up and shell controls
 *  of the cards that build them go in here beside these. */
// spec: UI#postgres
// spec: UI#guarded-controls
function ClusterActions({
  cluster,
  onChanged,
}: {
  cluster: PostgresCluster;
  onChanged: () => void;
}) {
  const [dialog, setDialog] = useState<ClusterDialog | null>(null);
  const { execute, loading, error, clearError } = useOiAction();
  const close = () => {
    setDialog(null);
    clearError();
  };
  const done = () => {
    close();
    onChanged();
  };
  const run = (method: string, extra: Record<string, unknown> = {}) => async () => {
    if ((await execute(method, { name: cluster.name, ...extra })) === null) return;
    done();
  };
  const withMappings = deletesWithMappings(cluster);

  return (
    <Box sx={{ display: "flex", gap: 0.5, justifyContent: "flex-end" }}>
      <OutlinedActionButton safety="write" size="small" onClick={() => setDialog("edit")}>
        Edit
      </OutlinedActionButton>
      <OutlinedActionButton safety="dangerous" size="small" onClick={() => setDialog("restart")}>
        Restart
      </OutlinedActionButton>
      <OutlinedActionButton safety="dangerous" size="small" onClick={() => setDialog("delete")}>
        Delete
      </OutlinedActionButton>
      {dialog === "edit" && (
        <EditClusterDialog cluster={cluster} onDone={done} onClose={close} />
      )}
      {dialog === "restart" && (
        <ConfirmDialog
          title={`Restart ${cluster.name}?`}
          consequence="Every app with a database on the cluster loses its connections while it restarts."
          confirmLabel="Restart"
          safety="dangerous"
          loading={loading}
          error={error}
          onConfirm={run("/postgres/clusters/restart")}
          onClose={close}
        />
      )}
      {dialog === "delete" && (
        <ConfirmDialog
          title={
            withMappings
              ? `Delete ${cluster.name} with its mappings?`
              : `Delete ${cluster.name}?`
          }
          consequence={[
            withMappings
              ? "Its data is held, and its Postgres databases are unmapped without being held, so their apps' workloads using them cannot start."
              : "The cluster stops, and its data is held, awaiting the operator's confirmation.",
            heldLostWith(cluster),
          ]
            .filter((sentence) => sentence !== null)
            .join(" ")}
          confirmLabel="Delete"
          safety="dangerous"
          loading={loading}
          error={error}
          onConfirm={run("/postgres/clusters/delete", withMappings ? { unmap: true } : {})}
          onClose={close}
        />
      )}
    </Box>
  );
}

/** Every cluster with what its listing reports of it. */
// spec: UI#postgres
export function ClusterTable({
  clusters,
  onChanged,
}: {
  clusters: PostgresCluster[];
  onChanged: () => void;
}) {
  if (clusters.length === 0) {
    return <Box sx={{ color: "text.secondary" }}>No clusters.</Box>;
  }
  return (
    <TableContainer component={Paper} variant="outlined">
      <Table size="small">
        <TableHead>
          <TableRow>
            <TableCell>Cluster</TableCell>
            <TableCell>Version</TableCell>
            <TableCell>State</TableCell>
            <TableCell>Weight</TableCell>
            <TableCell>Connections</TableCell>
            <TableCell>Last backup</TableCell>
            <TableCell />
          </TableRow>
        </TableHead>
        <TableBody>
          {clusters.map((c) => (
            <TableRow key={c.name} data-cluster={c.name}>
              <TableCell sx={{ fontFamily: "monospace" }}>{c.name}</TableCell>
              <TableCell>
                <ClusterVersion cluster={c} />
              </TableCell>
              <TableCell>
                <ClusterStateCell cluster={c} />
              </TableCell>
              <TableCell>{c.budget_weight}</TableCell>
              <TableCell>{connectionsText(c)}</TableCell>
              <TableCell>
                <LastBackup cluster={c} />
              </TableCell>
              <TableCell align="right">
                <ClusterActions cluster={c} onChanged={onChanged} />
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

