import {
  Box,
  FormControl,
  FormControlLabel,
  FormLabel,
  MenuItem,
  Radio,
  RadioGroup,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import { restorable } from "../../lib/postgres";
import { formatRelative } from "../../lib/relative";
import type { PostgresCluster, PostgresDatabase, PostgresHeldDatabase } from "../../lib/types";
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

const label = (d: { app: string; database: string }) => `${d.app} / ${d.database}`;

const monoSx = { fontFamily: "monospace" };

/** An option whose label runs past one line keeps its radio beside the first. */
const optionSx = { alignItems: "flex-start", "& .MuiFormControlLabel-label": { py: 0.875 } };

/** The database the mapping starts from: a new one, the one an operator placed
 *  on the cluster, or a held one, by its id. */
const CREATE = "create";
const ADOPT = "adopt";

// spec: UI#postgres
export function MapDatabaseDialog({
  database,
  held,
  clusters,
  onDone,
  onClose,
}: {
  database: PostgresDatabase;
  /** Every held database, or null where they could not be read. */
  held: PostgresHeldDatabase[] | null;
  clusters: PostgresCluster[];
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const matching = held === null ? [] : restorable(held, database);
  const [cluster, setCluster] = useState(matching[0]?.cluster ?? clusters[0]?.name ?? "");
  const offered = matching.filter((h) => h.cluster === cluster);
  const [chosen, setChosen] = useState<string | null>(null);

  // Nothing is chosen for the operator where the cluster holds this database's
  // earlier data, or could: a new database beside it, or old data in place of
  // a new one, would each go unnoticed.
  const from = chosen ?? (held !== null && offered.length === 0 ? CREATE : null);
  const canSubmit =
    cluster !== "" &&
    (from === CREATE || from === ADOPT || offered.some((h) => h.id === from));

  const submit = async () => {
    const params = {
      app: database.app,
      database: database.database,
      cluster,
      ...(from === ADOPT ? { adopt: true } : {}),
      ...(from !== ADOPT && from !== CREATE ? { held_database_id: from } : {}),
    };
    if ((await execute("/postgres/databases/map", params)) === null) return;
    onDone();
  };

  return (
    <ActionDialog
      title={`Map ${label(database)}`}
      submitLabel="Map"
      safety="write"
      canSubmit={canSubmit}
      loading={loading}
      error={error}
      onSubmit={submit}
      onClose={onClose}
    >
      <ClusterSelect
        clusters={clusters}
        value={cluster}
        onChange={(name) => {
          setCluster(name);
          setChosen(null);
        }}
      />
      <FormControl>
        <FormLabel id="map-from">Database</FormLabel>
        {held === null && (
          <Typography variant="body2" sx={{ color: "warning.main", my: 0.5 }}>
            The held databases could not be read.
          </Typography>
        )}
        <RadioGroup
          aria-labelledby="map-from"
          value={from ?? ""}
          onChange={(e) => setChosen(e.target.value)}
        >
          {offered.map((h) => (
            <FormControlLabel
              key={h.id}
              value={h.id}
              control={<Radio size="small" />}
              sx={optionSx}
              label={
                <>
                  Restore{" "}
                  <Box component="span" sx={monoSx}>
                    {h.dbname}
                  </Box>
                  <Typography variant="caption" component="div" sx={{ color: "text.secondary" }}>
                    Held {formatRelative(h.held_at)}:{" "}
                    {h.reason.charAt(0).toLowerCase() + h.reason.slice(1)}
                  </Typography>
                </>
              }
            />
          ))}
          <FormControlLabel
            value={CREATE}
            control={<Radio size="small" />}
            sx={optionSx}
            label="Create an empty database"
          />
          <FormControlLabel
            value={ADOPT}
            control={<Radio size="small" />}
            sx={optionSx}
            label={
              <>
                Adopt the database the cluster already holds as{" "}
                <Box component="span" sx={monoSx}>
                  {database.dbname}
                </Box>
              </>
            }
          />
        </RadioGroup>
      </FormControl>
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

// spec: UI#postgres
export function DropHeldDialog({
  held,
  onDone,
  onClose,
}: {
  held: PostgresHeldDatabase;
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const submit = async () => {
    if ((await execute("/postgres/held/drop", { id: held.id })) === null) return;
    onDone();
  };
  return (
    <ConfirmDialog
      title={`Drop ${label(held)}?`}
      consequence={
        <>
          <Box component="span" sx={monoSx}>
            {held.dbname}
          </Box>
          , held {formatRelative(held.held_at)}. Its data is removed permanently.
        </>
      }
      confirmLabel="Drop"
      safety="dangerous"
      loading={loading}
      error={error}
      onConfirm={submit}
      onClose={onClose}
    />
  );
}
