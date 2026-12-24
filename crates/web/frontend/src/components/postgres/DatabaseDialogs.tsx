import { Checkbox, FormControlLabel, MenuItem, TextField, Typography } from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import type { PostgresCluster, PostgresDatabase } from "../../lib/types";
import { ActionDialog } from "../ActionDialog";
import { ConfirmDialog } from "../ConfirmDialog";

function ClusterSelect({
  clusters,
  value,
  onChange,
}: {
  clusters: PostgresCluster[];
  value: string;
  onChange: (name: string) => void;
}) {
  return (
    <TextField
      select
      label="Cluster"
      size="small"
      value={value}
      onChange={(e) => onChange(e.target.value)}
    >
      {clusters.map((c) => (
        <MenuItem key={c.name} value={c.name}>
          {c.name}
        </MenuItem>
      ))}
    </TextField>
  );
}

const label = (d: PostgresDatabase) => `${d.app} / ${d.database}`;

// spec: UI#postgres
export function MapDatabaseDialog({
  database,
  clusters,
  onDone,
  onClose,
}: {
  database: PostgresDatabase;
  clusters: PostgresCluster[];
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const [cluster, setCluster] = useState(clusters[0]?.name ?? "");
  const [adopt, setAdopt] = useState(false);

  const submit = async () => {
    const params = { app: database.app, database: database.database, cluster, adopt };
    if ((await execute("/postgres/databases/map", params)) === null) return;
    onDone();
  };

  return (
    <ActionDialog
      title={`Map ${label(database)}`}
      submitLabel="Map"
      safety="write"
      canSubmit={cluster !== ""}
      loading={loading}
      error={error}
      onSubmit={submit}
      onClose={onClose}
    >
      <ClusterSelect clusters={clusters} value={cluster} onChange={setCluster} />
      <FormControlLabel
        control={<Checkbox checked={adopt} onChange={(e) => setAdopt(e.target.checked)} />}
        label={`Adopt the database the cluster already holds as ${database.dbname}`}
      />
    </ActionDialog>
  );
}

// spec: UI#postgres
export function RemapDatabaseDialog({
  database,
  clusters,
  onDone,
  onClose,
}: {
  database: PostgresDatabase;
  clusters: PostgresCluster[];
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const targets = clusters.filter((c) => c.name !== database.cluster);
  const [cluster, setCluster] = useState(targets[0]?.name ?? "");

  const submit = async () => {
    const params = { app: database.app, database: database.database, cluster };
    if ((await execute("/postgres/databases/remap", params)) === null) return;
    onDone();
  };

  return (
    <ActionDialog
      title={`Remap ${label(database)}`}
      submitLabel="Remap"
      safety="dangerous"
      canSubmit={cluster !== ""}
      loading={loading}
      error={error}
      onSubmit={submit}
      onClose={onClose}
    >
      <ClusterSelect clusters={targets} value={cluster} onChange={setCluster} />
      <Typography>
        Its database on the previous cluster is held, and its app uses the one placed on the
        target.
      </Typography>
    </ActionDialog>
  );
}

// spec: UI#postgres
export function UnmapDatabaseDialog({
  database,
  onDone,
  onClose,
}: {
  database: PostgresDatabase;
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const submit = async () => {
    const params = { app: database.app, database: database.database };
    if ((await execute("/postgres/databases/unmap", params)) === null) return;
    onDone();
  };
  return (
    <ConfirmDialog
      title={`Unmap ${label(database)}?`}
      consequence="Its database is held on the cluster, and its app's workloads using it cannot start."
      confirmLabel="Unmap"
      safety="dangerous"
      loading={loading}
      error={error}
      onConfirm={submit}
      onClose={onClose}
    />
  );
}
