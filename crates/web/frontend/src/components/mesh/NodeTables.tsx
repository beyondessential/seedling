import BlockIcon from "@mui/icons-material/Block";
import CancelIcon from "@mui/icons-material/Cancel";
import EditIcon from "@mui/icons-material/Edit";
import { Box, Chip, Divider, Stack, TableCell, TableRow, Typography } from "@mui/material";
import { useDialogAction } from "../../hooks/useDialogAction";
import { formatRelative, formatUntil } from "../../lib/relative";
import type { MeshInvite, MeshNode, MeshNodes, MeshNodeSummary } from "../../lib/types";
import { IconActionButton, PlainActionButton } from "../ActionButton";
import { ConfirmDialog } from "../ConfirmDialog";
import {
  isDevice,
  isSigner,
  listOf,
  More,
  nameOf,
  NodeName,
  secondary,
  ShowMore,
  TableSection,
  TYPE_NAMES,
  useRows,
} from "./nodes";

function At({ at, as = formatRelative }: { at: string; as?: (at: string) => string }) {
  return <span title={new Date(at).toLocaleString()}>{as(at)}</span>;
}

/** The type of a node, as far as its table's title leaves it to be told. */
// spec: UI#mesh
function typeIn(node: MeshNode): string {
  if (node.node_type === null) return "unknown";
  if (node.dormant || node.unread) return TYPE_NAMES[node.node_type].toLowerCase();
  return isSigner(node.node_type) ? "signer" : "member";
}

/** How a node is reached, or when it was last heard from where it is dormant,
 *  and what keeps it apart. One with no connection because there is no use for
 *  one is not out of reach. */
// spec: UI#mesh
function RouteCell({ node }: { node: MeshNode }) {
  if (node.unread) {
    return (
      <>
        after this server is upgraded
        {/* spec: UI#mesh */}
        {node.dormant && (
          <Typography variant="caption" sx={{ ...secondary, display: "block" }}>
            {node.last_heard_at ? (
              <>
                last heard from <At at={node.last_heard_at} />
              </>
            ) : (
              "never heard from"
            )}
          </Typography>
        )}
      </>
    );
  }
  const noRoute = !node.dormant && node.route === "none";
  // spec: UI#mesh
  const mark = node.incompatible ? "incompatible version" : noRoute ? "unreachable" : null;
  // One kept apart by its version is not said to be out of reach.
  // spec: UI#mesh
  const never = node.incompatible ? null : "never reached";
  const lastConnected = node.last_connected_at ? (
    <>
      last connected <At at={node.last_connected_at} />
    </>
  ) : (
    never
  );
  const reached = () => {
    if (node.dormant) return node.last_heard_at ? <At at={node.last_heard_at} /> : "never";
    if (node.route === "direct") return "direct";
    // spec: UI#mesh
    if (node.route === "relayed") return `via ${listOf(node.relays, node.relays_unlisted)}`;
    return node.route === "idle" ? "idle" : null;
  };
  return (
    <>
      {reached()}
      {!node.dormant && (node.route === "idle" || noRoute) && lastConnected && (
        <Typography variant="caption" sx={{ ...secondary, display: "block" }}>
          {lastConnected}
        </Typography>
      )}
      {mark && (
        <Chip
          size="small"
          variant="outlined"
          color="warning"
          label={mark}
          sx={{ display: "flex", width: "fit-content" }}
        />
      )}
    </>
  );
}

/** That a host is not tried at some of its addresses, and the way to have it
 *  tried there. */
// spec: UI#mesh
function LeftOut({ node, onAddresses }: { node: MeshNode; onAddresses: (n: MeshNode) => void }) {
  if (node.addresses_left_out.length === 0) return null;
  const leadsOver = (network: string) => node.addresses_left_out.some((at) => at.network === network);
  return (
    <>
      {leadsOver("tailscale") && (
        <Typography variant="caption" sx={{ ...secondary, display: "block" }}>
          not tried over Tailscale
        </Typography>
      )}
      {leadsOver("containers") && (
        <Typography variant="caption" sx={{ ...secondary, display: "block" }}>
          address clashes with this server’s containers
        </Typography>
      )}
      <PlainActionButton
        safety="write"
        size="small"
        sx={{ ml: -0.625, whiteSpace: "nowrap" }}
        aria-label={`Add address for ${nameOf(node)}…`}
        onClick={() => onAddresses(node)}
      >
        Add address…
      </PlainActionButton>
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

interface NodeActions {
  onAddresses: (node: MeshNode) => void;
  onRemove: (node: MeshNodeSummary) => void;
}

function ActionsCell({ node, onAddresses, onRemove }: { node: MeshNode } & NodeActions) {
  return (
    <TableCell align="right" sx={{ whiteSpace: "nowrap" }}>
      {/* spec: UI#a-host-nodes-addresses */}
      {!isDevice(node) && !node.unread && (
        <IconActionButton
          safety="write"
          tooltip="Addresses…"
          aria-label={`Addresses for ${nameOf(node)}…`}
          onClick={() => onAddresses(node)}
        >
          <EditIcon fontSize="small" />
        </IconActionButton>
      )}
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

interface Kind {
  title: string;
  /** What the column says of how a node is reached. */
  reached: string;
  of: MeshNode[];
}

function NodeTable({ title, reached, of, onAddresses, onRemove }: Kind & NodeActions) {
  const rows = useRows(of);
  return (
    <Box>
      <TableSection
        title={title}
        columns={["Node", "Type", reached, "Let in by"]}
        lastWidth={of.every((n) => isDevice(n) || n.unread) ? undefined : 100}
      >
        {rows.drawn.map((node) => (
          <TableRow key={node.node_id}>
            <TableCell>
              <NodeName node={node} />
            </TableCell>
            <TableCell>{typeIn(node)}</TableCell>
            <TableCell>
              <RouteCell node={node} />
              <LeftOut node={node} onAddresses={onAddresses} />
            </TableCell>
            <TableCell>
              <LetInBy node={node} />
            </TableCell>
            <ActionsCell node={node} onAddresses={onAddresses} onRemove={onRemove} />
          </TableRow>
        ))}
      </TableSection>
      <More unlisted={rows.left} />
      <ShowMore of={title} rows={rows} />
    </Box>
  );
}

// spec: UI#mesh
export function NodeTables({
  nodes: { nodes, unlisted },
  ...actions
}: { nodes: MeshNodes } & NodeActions) {
  const active = nodes.filter((n) => !n.dormant && !n.unread);
  const kinds: Kind[] = [
    { title: "Host nodes", reached: "Route", of: active.filter((n) => !isDevice(n)) },
    { title: "Device nodes", reached: "Route", of: active.filter(isDevice) },
    {
      title: "Not heard from in 30 days",
      reached: "Last heard from",
      of: nodes.filter((n) => n.dormant && !n.unread),
    },
    {
      title: "Let in by a newer version",
      reached: "Usable",
      of: nodes.filter((n) => n.unread),
    },
  ];
  return (
    <Stack spacing={4} divider={<Divider />}>
      {kinds
        .filter(({ of }) => of.length > 0)
        .map((kind) => (
          <NodeTable key={kind.title} {...kind} {...actions} />
        ))}
      {unlisted > 0 && <More unlisted={unlisted} />}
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
