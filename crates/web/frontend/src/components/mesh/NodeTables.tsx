import BlockIcon from "@mui/icons-material/Block";
import CancelIcon from "@mui/icons-material/Cancel";
import {
  Box,
  Chip,
  Divider,
  Paper,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Typography,
} from "@mui/material";
import { useState, type ReactNode } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import { formatRelative, formatUntil } from "../../lib/relative";
import type { MeshInvite, MeshNode, MeshNodeSummary } from "../../lib/types";
import { IconActionButton } from "../ActionButton";
import { ConfirmDialog } from "../ConfirmDialog";
import { isDevice, isSigner, nameOf, NodeName, TYPE_NAMES } from "./nodes";

const secondary = { color: "text.secondary" };

function At({ at }: { at: string }) {
  return <span title={new Date(at).toLocaleString()}>{formatRelative(at)}</span>;
}

function TableSection({
  title,
  columns,
  children,
}: {
  title: string;
  columns: string[];
  children: ReactNode;
}) {
  return (
    <Box>
      <Typography variant="subtitle1" sx={{ fontWeight: 600, mb: 1 }}>
        {title}
      </Typography>
      <TableContainer component={Paper} variant="outlined">
        <Table size="small" aria-label={title}>
          <TableHead>
            <TableRow>
              {columns.map((column) => (
                <TableCell key={column}>{column}</TableCell>
              ))}
              <TableCell sx={{ width: 60 }} />
            </TableRow>
          </TableHead>
          <TableBody>{children}</TableBody>
        </Table>
      </TableContainer>
    </Box>
  );
}

/** How a node is reached. One with no connection because there is no use for
 *  one is not out of reach. */
// spec: UI#mesh
function RouteCell({ node }: { node: MeshNode }) {
  if (node.route === "direct") return <>direct</>;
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
  const dormant = nodes.filter((n) => n.dormant);
  const kinds = [
    { title: "Host nodes", of: active.filter((n) => !isDevice(n)) },
    { title: "Device nodes", of: active.filter(isDevice) },
  ];
  return (
    <Stack spacing={4} divider={<Divider />}>
      {kinds
        .filter(({ of }) => of.length > 0)
        .map(({ title, of }) => (
          <TableSection key={title} title={title} columns={["Node", "Type", "Route", "Let in by"]}>
            {of.map((node) => (
              <TableRow key={node.node_id}>
                <TableCell>
                  <NodeName node={node} />
                </TableCell>
                <TableCell>
                  {node.node_type === null
                    ? "unknown"
                    : isSigner(node.node_type)
                      ? "signer"
                      : "member"}
                </TableCell>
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
      {dormant.length > 0 && (
        <TableSection
          title="Not heard from in 30 days"
          columns={["Node", "Type", "Last heard from", "Let in by"]}
        >
          {dormant.map((node) => (
            <TableRow key={node.node_id}>
              <TableCell>
                <NodeName node={node} />
              </TableCell>
              <TableCell>
                {node.node_type ? TYPE_NAMES[node.node_type].toLowerCase() : "unknown"}
              </TableCell>
              <TableCell>{node.last_heard_at ? <At at={node.last_heard_at} /> : "never"}</TableCell>
              <TableCell>
                <LetInBy node={node} />
              </TableCell>
              <RemoveCell node={node} onRemove={onRemove} />
            </TableRow>
          ))}
        </TableSection>
      )}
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
  const { execute, loading, error, clearError } = useOiAction();
  const [cancelling, setCancelling] = useState<string | null>(null);
  const cancel = async () => {
    if ((await execute("/mesh/invites/cancel", { invite_id: cancelling })) === null) return;
    setCancelling(null);
    onChanged();
  };
  return (
    <>
      <TableSection title="Invites" columns={["Invite", "For", "Expires"]}>
        {invites.map((invite) => (
          <TableRow key={invite.invite_id}>
            <TableCell>Ticket</TableCell>
            <TableCell>{TYPE_NAMES[invite.node_type]}</TableCell>
            <TableCell>
              <span title={new Date(invite.expires_at).toLocaleString()}>
                {formatUntil(invite.expires_at)}
              </span>
            </TableCell>
            <TableCell align="right">
              <IconActionButton
                safety="dangerous"
                tooltip="Cancel invite"
                onClick={() => {
                  clearError();
                  setCancelling(invite.invite_id);
                }}
              >
                <CancelIcon fontSize="small" />
              </IconActionButton>
            </TableCell>
          </TableRow>
        ))}
      </TableSection>
      {cancelling !== null && (
        <ConfirmDialog
          title="Cancel this invite?"
          consequence="Its ticket no longer lets anyone in."
          confirmLabel="Cancel invite"
          safety="dangerous"
          loading={loading}
          error={error}
          onConfirm={() => void cancel()}
          onClose={() => setCancelling(null)}
        />
      )}
    </>
  );
}
