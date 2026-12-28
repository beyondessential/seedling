import BlockIcon from "@mui/icons-material/Block";
import CancelIcon from "@mui/icons-material/Cancel";
import { Chip, Divider, Stack, TableCell, TableRow, Typography } from "@mui/material";
import { useDialogAction } from "../../hooks/useDialogAction";
import { formatRelative, formatUntil } from "../../lib/relative";
import type { MeshInvite, MeshNode, MeshNodeSummary } from "../../lib/types";
import { IconActionButton } from "../ActionButton";
import { ConfirmDialog } from "../ConfirmDialog";
import {
  isDevice,
  isSigner,
  listOf,
  nameOf,
  NodeName,
  secondary,
  TableSection,
  TYPE_NAMES,
} from "./nodes";

function At({ at, as = formatRelative }: { at: string; as?: (at: string) => string }) {
  return <span title={new Date(at).toLocaleString()}>{as(at)}</span>;
}

/** The type of a node, as far as its table's title leaves it to be told. */
// spec: UI#mesh
function typeIn(node: MeshNode): string {
  if (node.node_type === null) return "unknown";
  if (node.dormant) return TYPE_NAMES[node.node_type].toLowerCase();
  return isSigner(node.node_type) ? "signer" : "member";
}

/** How a node is reached, or when it was last heard from where it is dormant.
 *  One with no connection because there is no use for one is not out of reach. */
// spec: UI#mesh
function RouteCell({ node }: { node: MeshNode }) {
  if (node.dormant) return node.last_heard_at ? <At at={node.last_heard_at} /> : <>never</>;
  if (node.route === "direct") return <>direct</>;
  // spec: UI#mesh
  if (node.route === "relayed") return <>via {listOf(node.relays)}</>;
  return (
    <>
      {node.route === "idle" ? (
        "idle"
      ) : (
        <Chip size="small" variant="outlined" color="warning" label="unreachable" />
      )}
      <Typography variant="caption" sx={{ ...secondary, display: "block" }}>
        {node.last_connected_at ? <At at={node.last_connected_at} /> : "never reached"}
      </Typography>
    </>
  );
}

// spec: UI#mesh
function LetInBy({ node }: { node: MeshNode }) {
  return (
    <>
      {nameOf(node.admitted_by)}
      {node.admitted_by_revoked && (
        <Typography variant="caption" sx={{ display: "block", color: "warning.main" }}>
          since lost or stolen
        </Typography>
      )}
    </>
  );
}

function RemoveCell({ node, onRemove }: { node: MeshNode; onRemove: (n: MeshNodeSummary) => void }) {
  return (
    <TableCell align="right">
      <IconActionButton
        safety="dangerous"
        tooltip="Remove…"
        aria-label={`Remove ${nameOf(node)}…`}
        onClick={() => onRemove(node)}
      >
        <BlockIcon fontSize="small" />
      </IconActionButton>
    </TableCell>
  );
}

// spec: UI#mesh
export function NodeTables({
  nodes,
  onRemove,
}: {
  nodes: MeshNode[];
  onRemove: (node: MeshNodeSummary) => void;
}) {
  const active = nodes.filter((n) => !n.dormant);
  const kinds = [
    { title: "Host nodes", reached: "Route", of: active.filter((n) => !isDevice(n)) },
    { title: "Device nodes", reached: "Route", of: active.filter(isDevice) },
    {
      title: "Not heard from in 30 days",
      reached: "Last heard from",
      of: nodes.filter((n) => n.dormant),
    },
  ];
  return (
    <Stack spacing={4} divider={<Divider />}>
      {kinds
        .filter(({ of }) => of.length > 0)
        .map(({ title, reached, of }) => (
          <TableSection key={title} title={title} columns={["Node", "Type", reached, "Let in by"]}>
            {of.map((node) => (
              <TableRow key={node.node_id}>
                <TableCell>
                  <NodeName node={node} />
                </TableCell>
                <TableCell>{typeIn(node)}</TableCell>
                <TableCell>
                  <RouteCell node={node} />
                </TableCell>
                <TableCell>
                  <LetInBy node={node} />
                </TableCell>
                <RemoveCell node={node} onRemove={onRemove} />
              </TableRow>
            ))}
          </TableSection>
        ))}
    </Stack>
  );
}

// spec: UI#mesh
export function InvitesTable({
  invites,
  onChanged,
}: {
  invites: MeshInvite[];
  onChanged: () => void;
}) {
  const cancel = useDialogAction<string>(onChanged);
  return (
    <>
      <TableSection title="Invites" columns={["Invite", "For", "Expires"]}>
        {invites.map((invite) => (
          <TableRow key={invite.invite_id}>
            <TableCell>Ticket</TableCell>
            <TableCell>{TYPE_NAMES[invite.node_type]}</TableCell>
            <TableCell>
              <At at={invite.expires_at} as={formatUntil} />
            </TableCell>
            <TableCell align="right">
              <IconActionButton
                safety="dangerous"
                tooltip="Cancel invite"
                onClick={() => cancel.open(invite.invite_id)}
              >
                <CancelIcon fontSize="small" />
              </IconActionButton>
            </TableCell>
          </TableRow>
        ))}
      </TableSection>
      {cancel.on !== null && (
        <ConfirmDialog
          title="Cancel this invite?"
          consequence="Its ticket no longer lets anyone in."
          confirmLabel="Cancel invite"
          safety="dangerous"
          onConfirm={() => void cancel.run("/mesh/invites/cancel", { invite_id: cancel.on })}
          {...cancel.dialog}
        />
      )}
    </>
  );
}
