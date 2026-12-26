import { Box, Typography } from "@mui/material";
import type { MeshNodeSummary, MeshNodeType } from "../../lib/types";

export const mono = { fontFamily: "monospace" };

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

/** Names as a sentence lists them: "A, B and C". */
export function listOf(nodes: MeshNodeSummary[]): string {
  const names = nodes.map(nameOf);
  const last = names.pop();
  return names.length > 0 ? `${names.join(", ")} and ${last}` : (last ?? "");
}

/** A node in a table: its description over its mesh name. */
// spec: MADR#descriptions
export function NodeName({ node }: { node: MeshNodeSummary }) {
  if (node.description === null) {
    return (
      <Box component="span" sx={mono}>
        {node.mesh_name}
      </Box>
    );
  }
  return (
    <>
      {node.description}
      <Typography variant="caption" sx={{ ...mono, display: "block", color: "text.secondary" }}>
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
      <Box component="span" sx={mono}>
        {node.mesh_name}
      </Box>
    </>
  );
}
