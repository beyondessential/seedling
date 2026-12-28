import {
  Box,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Typography,
} from "@mui/material";
import { formatBitsPerSecond } from "../../lib/metricUnits";
import { formatBytes } from "../../lib/metricUnits";
import type { MeshRelayedPair } from "../../lib/types";
import { nameOf, secondary } from "./nodes";

const keyOf = (pair: MeshRelayedPair) => pair.nodes.map((node) => node.node_id).join(" ");

/** The pairs of nodes the host carries traffic between, the fastest first.
 *  `carried` adds how much it has carried for each over the last day. */
// spec: UI#mesh
export function RelayedTable({
  pairs,
  heading,
  carried = false,
}: {
  pairs: MeshRelayedPair[];
  /** A title above the table, for one that is not inside a dialog. */
  heading?: string;
  carried?: boolean;
}) {
  return (
    <Box>
      {heading && (
        <Typography variant="subtitle1" sx={{ fontWeight: 600, mb: 1 }}>
          {heading}
        </Typography>
      )}
      <TableContainer component={Paper} variant="outlined">
        <Table size="small" aria-label="Relaying for">
          <TableHead>
            <TableRow>
              <TableCell>Nodes</TableCell>
              <TableCell sx={{ width: 160 }}>Now</TableCell>
              {carried && <TableCell sx={{ width: 160 }}>Last 24 h</TableCell>}
            </TableRow>
          </TableHead>
          <TableBody>
            {pairs.map((pair) => (
              <TableRow key={keyOf(pair)}>
                <TableCell>
                  {nameOf(pair.nodes[0])} ↔ {nameOf(pair.nodes[1])}
                </TableCell>
                <TableCell>
                  {pair.use === "backup" ? (
                    <Box component="span" sx={secondary}>
                      backup
                    </Box>
                  ) : (
                    formatBitsPerSecond(pair.rate)
                  )}
                </TableCell>
                {carried && <TableCell>{formatBytes(pair.carried)}</TableCell>}
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </TableContainer>
    </Box>
  );
}
