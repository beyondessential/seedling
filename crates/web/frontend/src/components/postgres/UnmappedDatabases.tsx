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
  Typography,
} from "@mui/material";
import { useState } from "react";
import { Link } from "react-router-dom";
import type { PostgresCluster, PostgresDatabase, PostgresHeldDatabase } from "../../lib/types";
import { OutlinedActionButton } from "../ActionButton";
import { MapDatabaseDialog } from "./DatabaseDialogs";

/** The Postgres databases that are mapped to no cluster, apart from the
 *  clusters' own. */
// spec: UI#postgres
export function UnmappedDatabases({
  databases,
  held,
  clusters,
  onChanged,
}: {
  databases: PostgresDatabase[];
  /** Null where the held databases could not be read. */
  held: PostgresHeldDatabase[] | null;
  clusters: PostgresCluster[];
  onChanged: () => void;
}) {
  const [mapping, setMapping] = useState<PostgresDatabase | null>(null);
  return (
    <Box>
      <Typography variant="h6" sx={{ mb: 1 }}>
        Unmapped databases
      </Typography>
      {databases.length === 0 ? (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          Every database is mapped to a cluster.
        </Typography>
      ) : (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>App</TableCell>
                <TableCell>Database</TableCell>
                <TableCell>Minimum major</TableCell>
                <TableCell>Extensions</TableCell>
                <TableCell />
              </TableRow>
            </TableHead>
            <TableBody>
              {databases.map((d) => (
                <TableRow key={`${d.app}/${d.database}`}>
                  <TableCell>
                    <Link to={`/apps/${d.app}`}>{d.app}</Link>
                  </TableCell>
                  <TableCell>
                    {d.database}
                    {!d.declared && (
                      <Chip
                        size="small"
                        variant="outlined"
                        label="not declared"
                        sx={{ ml: 1 }}
                      />
                    )}
                  </TableCell>
                  <TableCell>{d.min_major}</TableCell>
                  <TableCell sx={{ fontFamily: "monospace" }}>
                    {d.extensions.length > 0 ? d.extensions.join(", ") : "—"}
                  </TableCell>
                  <TableCell align="right">
                    <OutlinedActionButton
                      safety="write"
                      size="small"
                      disabled={clusters.length === 0}
                      tooltip={clusters.length === 0 ? "There is no cluster to map to" : undefined}
                      onClick={() => setMapping(d)}
                    >
                      Map
                    </OutlinedActionButton>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}
      {mapping && (
        <MapDatabaseDialog
          database={mapping}
          held={held}
          clusters={clusters}
          onDone={() => {
            setMapping(null);
            onChanged();
          }}
          onClose={() => setMapping(null)}
        />
      )}
    </Box>
  );
}
