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
import { Children, type ReactNode } from "react";
import { Link } from "react-router-dom";
import type { MeshNodeSummary, MeshNodeType } from "../../lib/types";

export const mono = { fontFamily: "monospace" };
export const secondary = { color: "text.secondary" };

/** A name or an address within other text. */
export function Mono({ children }: { children: ReactNode }) {
  return (
    <Box component="span" sx={mono}>
      {children}
    </Box>
  );
}

export const TYPE_NAMES: Record<MeshNodeType, string> = {
  host_signer: "Host signer",
  host_member: "Host member",
  device_signer: "Device signer",
  device_member: "Device member",
};

export function isDevice(node: MeshNodeSummary): boolean {
  return node.node_type === "device_signer" || node.node_type === "device_member";
}

export function isSigner(type: MeshNodeType | null): boolean {
  return type === "host_signer" || type === "device_signer";
}

/** What a node is called in a sentence. */
// spec: MADR#descriptions
export function nameOf(node: MeshNodeSummary): string {
  return node.description ?? node.mesh_name;
}

/** Names as a sentence lists them: "A, B and C", or "A, B and 3 more" where the
 *  server left some out. */
export function listOf(nodes: MeshNodeSummary[], unlisted = 0): string {
  const names = nodes.map(nameOf);
  if (unlisted > 0) names.push(`${unlisted.toLocaleString()} more`);
  const last = names.pop();
  return names.length > 0 ? `${names.join(", ")} and ${last}` : (last ?? "");
}

/** The end of a list that the server left some out of. */
// spec: UI#mesh
export function More({ unlisted, result }: { unlisted: number; result?: string }) {
  if (unlisted === 0) return null;
  return (
    <Typography variant="body2" sx={{ ...secondary, mt: 1 }}>
      and {unlisted.toLocaleString()} more{result && `, ${result}`}
    </Typography>
  );
}

/** The title of a page under the Mesh page. */
export function SubpageTitle({ children }: { children: string }) {
  return (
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
      {` / ${children}`}
    </Typography>
  );
}

/** A titled table with what can be done to all of it, whose last column holds
 *  what can be done to each row. A `lastWidth` of null leaves that column out. */
export function TableSection({
  title,
  heading = "h6",
  action,
  columns,
  lastWidth = 60,
  empty,
  children,
}: {
  title: string;
  /** The level of the title: below a page's own, or a dialog's. */
  heading?: "h6" | "h3";
  action?: ReactNode;
  columns: string[];
  lastWidth?: number | "auto" | null;
  /** What is said in place of a table with no rows. */
  empty?: string;
  children: ReactNode;
}) {
  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", mb: 1, gap: 1 }}>
        <Typography
          variant="subtitle1"
          component={heading}
          sx={{ fontWeight: 600, flexGrow: 1 }}
        >
          {title}
        </Typography>
        {action}
      </Box>
      {empty !== undefined && Children.count(children) === 0 ? (
        <Typography variant="body2" sx={secondary}>
          {empty}
        </Typography>
      ) : (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small" aria-label={title}>
            <TableHead>
              <TableRow>
                {columns.map((column) => (
                  <TableCell key={column}>{column}</TableCell>
                ))}
                {lastWidth !== null && <TableCell sx={{ width: lastWidth }} />}
              </TableRow>
            </TableHead>
            <TableBody>{children}</TableBody>
          </Table>
        </TableContainer>
      )}
    </Box>
  );
}

/** A node in a table: its description over its mesh name. */
// spec: MADR#descriptions
export function NodeName({ node }: { node: MeshNodeSummary }) {
  if (node.description === null) {
    return <Mono>{node.mesh_name}</Mono>;
  }
  return (
    <>
      {node.description}
      <Typography variant="caption" sx={{ ...mono, ...secondary, display: "block" }}>
        {node.mesh_name}
      </Typography>
    </>
  );
}

/** A node at the head of a sentence about it. */
export function NodeInText({ node }: { node: MeshNodeSummary }) {
  return (
    <>
      {node.description !== null && <strong>{node.description} </strong>}
      <Mono>{node.mesh_name}</Mono>
    </>
  );
}
