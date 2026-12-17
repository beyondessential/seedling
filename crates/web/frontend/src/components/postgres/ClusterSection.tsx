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
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import { Link } from "react-router-dom";
import { useOiAction } from "../../hooks/useOiAction";
import type { PostgresCluster, PostgresDatabase } from "../../lib/types";
import { OutlinedActionButton } from "../ActionButton";
import { OiErrorAlert } from "../OiErrorAlert";
import { RemapDatabaseDialog, UnmapDatabaseDialog } from "./DatabaseDialogs";

const monoSx = { fontFamily: "monospace" };

/** A database's readiness: Ready, or the reason it is not. */
// spec: UI#postgres
export function Readiness({ database }: { database: PostgresDatabase }) {
  if (database.ready) return <Chip size="small" color="success" label="Ready" />;
  return (
    <Chip
      size="small"
      color="warning"
      variant="outlined"
      label={database.not_ready ?? "Not ready"}
      sx={{ height: "auto", "& .MuiChip-label": { whiteSpace: "normal", py: 0.25 } }}
    />
  );
}

function OverridesEditor({
  cluster,
  onChanged,
}: {
  cluster: PostgresCluster;
  onChanged: () => void;
}) {
  const { execute, loading, error, clearError } = useOiAction();
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const overrides = Object.entries(cluster.overrides);
  const running = cluster.state === "running";

  const set = async () => {
    clearError();
    if ((await execute("/postgres/clusters/settings", {
      name: cluster.name,
      set: { [name.trim()]: value },
    })) === null) return;
    setName("");
    setValue("");
    onChanged();
  };
  const unset = async (setting: string) => {
    clearError();
    if ((await execute("/postgres/clusters/settings", {
      name: cluster.name,
      unset: [setting],
    })) === null) return;
    onChanged();
  };

  return (
    <Box>
      <Typography variant="subtitle2" sx={{ mb: 0.5 }}>
        Setting overrides
      </Typography>
      {overrides.length > 0 && (
        <TableContainer component={Paper} variant="outlined" sx={{ mb: 1 }}>
          <Table size="small">
            <TableBody>
              {overrides.map(([setting, v]) => (
                <TableRow key={setting}>
                  <TableCell sx={monoSx}>{setting}</TableCell>
                  <TableCell sx={monoSx}>{v}</TableCell>
                  <TableCell align="right" width={80}>
                    <OutlinedActionButton
                      safety="dangerous"
                      size="small"
                      disabled={loading}
                      onClick={() => unset(setting)}
                    >
                      Remove
                    </OutlinedActionButton>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}
      <Box sx={{ display: "flex", gap: 1, alignItems: "center" }}>
        <TextField
          size="small"
          label="Setting"
          value={name}
          onChange={(e) => setName(e.target.value)}
        />
        <TextField
          size="small"
          label="Value"
          value={value}
          onChange={(e) => setValue(e.target.value)}
        />
        <OutlinedActionButton
          safety="write"
          size="small"
          tooltip={running ? undefined : "Overrides can be set only while the cluster is running"}
          disabled={loading || !running || name.trim() === ""}
          onClick={set}
        >
          Set override
        </OutlinedActionButton>
      </Box>
      {error && (
        <Box sx={{ mt: 1 }}>
          <OiErrorAlert error={error} />
        </Box>
      )}
    </Box>
  );
}

type DatabaseDialog = { kind: "remap" | "unmap"; database: PostgresDatabase };

function ClusterDatabases({
  cluster,
  databases,
  clusters,
  onChanged,
}: {
  cluster: PostgresCluster;
  /** The databases mapped to this cluster, or null where they could not be
   *  read, which must not read as none being mapped. */
  databases: PostgresDatabase[] | null;
  clusters: PostgresCluster[];
  onChanged: () => void;
}) {
  const [dialog, setDialog] = useState<DatabaseDialog | null>(null);
  const done = () => {
    setDialog(null);
    onChanged();
  };
  const close = () => setDialog(null);
  const others = clusters.filter((c) => c.name !== cluster.name);

  return (
    <Box>
      <Typography variant="subtitle2" sx={{ mb: 0.5 }}>
        Databases
      </Typography>
      {databases === null ? (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          The databases could not be read.
        </Typography>
      ) : databases.length === 0 ? (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          No databases are mapped to this cluster.
        </Typography>
      ) : (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>App</TableCell>
                <TableCell>Database</TableCell>
                <TableCell>Name on cluster</TableCell>
                <TableCell>Status</TableCell>
                <TableCell />
              </TableRow>
            </TableHead>
            <TableBody>
              {databases.map((d) => (
                <TableRow key={`${d.app}/${d.database}`}>
                  <TableCell>
                    <Link to={`/apps/${d.app}`}>{d.app}</Link>
                  </TableCell>
                  <TableCell>{d.database}</TableCell>
                  <TableCell sx={monoSx}>{d.dbname}</TableCell>
                  <TableCell>
                    <Readiness database={d} />
                  </TableCell>
                  <TableCell align="right">
                    <Box sx={{ display: "flex", gap: 0.5, justifyContent: "flex-end" }}>
                      <OutlinedActionButton
                        safety="dangerous"
                        size="small"
                        disabled={others.length === 0}
                        tooltip={others.length === 0 ? "There is no other cluster" : undefined}
                        onClick={() => setDialog({ kind: "remap", database: d })}
                      >
                        Remap
                      </OutlinedActionButton>
                      <OutlinedActionButton
                        safety="dangerous"
                        size="small"
                        onClick={() => setDialog({ kind: "unmap", database: d })}
                      >
                        Unmap
                      </OutlinedActionButton>
                    </Box>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}
      {dialog?.kind === "remap" && (
        <RemapDatabaseDialog
          database={dialog.database}
          clusters={clusters}
          onDone={done}
          onClose={close}
        />
      )}
      {dialog?.kind === "unmap" && (
        <UnmapDatabaseDialog database={dialog.database} onDone={done} onClose={close} />
      )}
    </Box>
  );
}

/** Where the cluster's held databases are listed. The card that builds
 *  `/postgres/held/*` fills this in; until then it shows nothing. */
function ClusterHeldDatabases(_props: { cluster: PostgresCluster }) {
  return null;
}

/** Everything under one cluster: its overrides, its mapped databases, and the
 *  places later cards fill, for held databases and backups. */
// spec: UI#postgres
export function ClusterSection({
  cluster,
  databases,
  clusters,
  onChanged,
}: {
  cluster: PostgresCluster;
  /** Null where the databases could not be read. */
  databases: PostgresDatabase[] | null;
  clusters: PostgresCluster[];
  onChanged: () => void;
}) {
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }} data-cluster-section={cluster.name}>
      <Box sx={{ display: "flex", alignItems: "baseline", gap: 1.5 }}>
        <Typography variant="h6" sx={monoSx}>
          {cluster.name}
        </Typography>
        <Typography variant="body2" sx={{ color: "text.secondary", ...monoSx }}>
          {cluster.base_image}
        </Typography>
        <Chip size="small" variant="outlined" label={`priority ${cluster.priority}`} />
        {cluster.extensions.map((e) => (
          <Chip key={e} size="small" variant="outlined" label={e} sx={monoSx} />
        ))}
      </Box>
      <ClusterDatabases
        cluster={cluster}
        databases={databases}
        clusters={clusters}
        onChanged={onChanged}
      />
      <ClusterHeldDatabases cluster={cluster} />
      <OverridesEditor cluster={cluster} onChanged={onChanged} />
    </Box>
  );
}

