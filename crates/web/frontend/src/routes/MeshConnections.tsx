import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Alert,
  AlertTitle,
  Autocomplete,
  Box,
  CircularProgress,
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
import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { IconActionButton, OutlinedActionButton } from "../components/ActionButton";
import { mono, secondary } from "../components/mesh/nodes";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useConnections } from "../hooks/useConnections";
import { useOiQuery, type OiQueryError } from "../hooks/useOi";
import { exportLines, type ConnectionFilter } from "../lib/connections";
import { saveAs } from "../lib/download";
import { formatBytes } from "../lib/metricUnits";
import type { MeshConnection, MeshExposedService, MeshNode, MeshRefusal } from "../lib/types";

const DAY = { day: "numeric", month: "short" } as const;
const TIME = { hour: "2-digit", minute: "2-digit", second: "2-digit" } as const;

/** A time as the log shows it, without the day where that is the same as
 *  `beside`'s. */
function shortTime(at: string, beside?: string): string {
  const date = new Date(at);
  const isSameDay =
    beside !== undefined && new Date(beside).toDateString() === date.toDateString();
  return date.toLocaleString(undefined, isSameDay ? TIME : { ...DAY, ...TIME });
}

// spec: MSHM#listing-connections
const REFUSALS: Record<MeshRefusal, string> = {
  not_offered: "no access",
  target_refused: "refused by its target",
  target_unreachable: "target out of reach",
  node_unreachable: "node out of reach",
  given_up: "given up on",
};

function whyRefused({ reason, direction, service }: MeshConnection): string | null {
  if (reason === null) return null;
  if (reason === "not_offered") {
    if (direction === "out") return "not offered to this server";
    if (service === null) return "no such service";
  }
  return REFUSALS[reason];
}

/** When a connection closed, or what became of one that did not. */
// spec: UI#connection-log
function Ended({ entry }: { entry: MeshConnection }) {
  const { state, count, opened_at, closed_at } = entry;
  if (state === "closed") return closed_at && <Time at={closed_at} beside={opened_at} />;
  const until = state === "refused" && count > 1 && closed_at;
  return (
    <Box component="span" sx={{ color: state === "open" ? "success.main" : "warning.main" }}>
      {state}
      {count > 1 && ` ${count} times`}
      {until && (
        <>
          {" until "}
          <Time at={until} beside={opened_at} />
        </>
      )}
    </Box>
  );
}

function Time({ at, beside }: { at: string; beside?: string }) {
  return <span title={new Date(at).toLocaleString()}>{shortTime(at, beside)}</span>;
}

function Row({ entry }: { entry: MeshConnection }) {
  const refused = whyRefused(entry);
  return (
    <TableRow>
      <TableCell>
        <Time at={entry.opened_at} />
      </TableCell>
      <TableCell>
        <Ended entry={entry} />
      </TableCell>
      <TableCell sx={{ overflowWrap: "anywhere" }} title={entry.mesh_name}>
        {entry.direction === "in" ? "from " : "to "}
        {entry.description ?? (
          <Box component="span" sx={mono}>
            {entry.mesh_name}
          </Box>
        )}
      </TableCell>
      <TableCell sx={mono}>
        {entry.service !== null && `${entry.service} `}
        {entry.port}/{entry.protocol}
        {refused && (
          <Typography variant="caption" sx={{ ...secondary, display: "block" }}>
            {refused}
          </Typography>
        )}
      </TableCell>
      {[entry.bytes_sent, entry.bytes_received].map((bytes, i) => (
        <TableCell key={i} align="right" sx={{ whiteSpace: "nowrap" }}>
          {bytes !== null && formatBytes(bytes)}
        </TableCell>
      ))}
    </TableRow>
  );
}

/** A filter that offers what is known, and takes anything typed, since the log
 *  has nodes and services that are gone. */
function Search({
  label,
  all,
  options,
  onChange,
}: {
  label: string;
  all: string;
  options: { value: string; name?: string }[];
  onChange: (value: string | undefined) => void;
}) {
  const typed = (text: string) => options.find(({ name }) => name === text)?.value ?? text;
  return (
    <Autocomplete
      freeSolo
      forcePopupIcon
      autoSelect
      size="small"
      options={options}
      getOptionLabel={(option) =>
        typeof option === "string" ? option : (option.name ?? option.value)
      }
      getOptionKey={(option) => (typeof option === "string" ? option : option.value)}
      onChange={(_, chosen) =>
        onChange((typeof chosen === "string" ? typed(chosen.trim()) : chosen?.value) || undefined)
      }
      renderOption={({ key, ...props }, { value, name }) => (
        <li key={key} {...props}>
          <Box sx={{ minWidth: 0, overflowWrap: "anywhere" }}>
            {name}
            <Typography
              variant={name ? "caption" : "body1"}
              sx={{ ...mono, ...(name && secondary), display: "block" }}
            >
              {value}
            </Typography>
          </Box>
        </li>
      )}
      renderInput={(params) => (
        <TextField
          {...params}
          label={label}
          placeholder={all}
          slotProps={{ ...params.slotProps, inputLabel: { shrink: true } }}
        />
      )}
    />
  );
}

function DateSearch({
  label,
  onChange,
}: {
  label: string;
  onChange: (at: string | undefined) => void;
}) {
  return (
    <TextField
      type="datetime-local"
      label={label}
      size="small"
      onChange={(e) =>
        onChange(e.target.value ? new Date(e.target.value).toISOString() : undefined)
      }
      slotProps={{ inputLabel: { shrink: true } }}
    />
  );
}

/** The first of each value. */
function distinct<T extends { value: string }>(options: T[]): T[] {
  const seen = new Set<string>();
  return options.filter(({ value }) => !seen.has(value) && seen.add(value));
}

// spec: UI#connection-log
export default function MeshConnections() {
  const [filter, setFilter] = useState<ConnectionFilter>({});
  const { connections, more, loading, error, reload, loadOlder, page } = useConnections(filter);
  // Only for what the filters offer, which does without them where the node
  // cannot be used.
  const nodes = useOiQuery<MeshNode[]>("/mesh/nodes/list", {});
  const services = useOiQuery<MeshExposedService[]>("/mesh/services/list", {});
  const [exporting, setExporting] = useState(false);
  const [exportError, setExportError] = useState<OiQueryError | null>(null);

  const offered = useMemo(
    () => ({
      nodes: distinct(
        [...(nodes.data ?? []), ...(connections ?? [])].map(({ mesh_name, description }) => ({
          value: mesh_name,
          name: description ?? undefined,
        })),
      ),
      services: distinct(
        [
          ...(services.data ?? []).map(({ name }) => name),
          ...(connections ?? []).map(({ service }) => service),
        ].flatMap((value) => (value === null ? [] : [{ value }])),
      ),
    }),
    [nodes.data, services.data, connections],
  );
  const narrow = (by: Partial<ConnectionFilter>) => setFilter((prev) => ({ ...prev, ...by }));

  // spec: MSHM#connection-log-export
  const save = async () => {
    setExporting(true);
    setExportError(null);
    try {
      const lines = await exportLines(page);
      const today = new Date().toISOString().slice(0, 10);
      saveAs(lines, "text/csv;charset=utf-8", `mesh-connections-${today}.csv`);
    } catch (e) {
      setExportError(e as OiQueryError);
    } finally {
      setExporting(false);
    }
  };

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", flexWrap: "wrap", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          <Box
            component={Link}
            to="/mesh"
            sx={{
              color: "primary.main",
              textDecoration: "none",
              "&:hover": { textDecoration: "underline" },
            }}
          >
            Mesh
          </Box>
          {" / Connection log"}
        </Typography>
        <IconActionButton safety="read" tooltip="Refresh" onClick={reload} disabled={loading}>
          <RefreshIcon />
        </IconActionButton>
        <OutlinedActionButton
          safety="read"
          size="small"
          disabled={exporting || !connections?.length || error !== null}
          onClick={() => void save()}
        >
          {exporting ? "Exporting…" : "Export"}
        </OutlinedActionButton>
      </Box>
      <Box
        sx={{
          display: "grid",
          gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr", md: "repeat(4, minmax(0, 1fr))" },
          gap: 1,
          mb: 2,
        }}
      >
        <Search
          label="Node"
          all="All nodes"
          options={offered.nodes}
          onChange={(node) => narrow({ node })}
        />
        <Search
          label="Service"
          all="All services"
          options={offered.services}
          onChange={(service) => narrow({ service })}
        />
        <DateSearch label="From" onChange={(from) => narrow({ from })} />
        <DateSearch label="To" onChange={(to) => narrow({ to })} />
      </Box>
      {exportError && <OiErrorAlert error={exportError} />}
      {error ? (
        error.refused ? (
          <OiErrorAlert error={error} />
        ) : (
          <Alert severity="error">
            <AlertTitle>The connection log cannot be read</AlertTitle>
            <Box component="span" sx={{ ...mono, overflowWrap: "anywhere" }}>
              {error.message}
            </Box>
          </Alert>
        )
      ) : (
        <>
          {connections?.length === 0 && (
            <Typography sx={secondary}>No connections.</Typography>
          )}
          {!!connections?.length && (
            <TableContainer component={Paper} variant="outlined">
              <Table size="small" aria-label="Connections">
                <TableHead>
                  <TableRow>
                    <TableCell>Opened</TableCell>
                    <TableCell>Closed</TableCell>
                    <TableCell>Node</TableCell>
                    <TableCell>Service</TableCell>
                    <TableCell align="right">Sent</TableCell>
                    <TableCell align="right">Received</TableCell>
                  </TableRow>
                </TableHead>
                <TableBody>
                  {connections.map((entry) => (
                    <Row key={entry.connection_id} entry={entry} />
                  ))}
                </TableBody>
              </Table>
            </TableContainer>
          )}
          <Box sx={{ display: "flex", justifyContent: "center", mt: 2 }}>
            {loading ? (
              <CircularProgress size={24} />
            ) : (
              more && (
                <OutlinedActionButton safety="read" size="small" onClick={loadOlder}>
                  Load older
                </OutlinedActionButton>
              )
            )}
          </Box>
        </>
      )}
    </Box>
  );
}
