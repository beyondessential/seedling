import {
  Alert,
  Box,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  LinearProgress,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Typography,
} from "@mui/material";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import type {
  MeshNodeSummary,
  MeshNodeType,
  MeshRemoval,
  MeshRemovalReason,
  MeshReview,
} from "../../lib/types";
import { SolidActionButton } from "../ActionButton";
import { OiErrorAlert } from "../OiErrorAlert";
import { isDevice, isSigner, nameOf, NodeInText, NodeName } from "./nodes";
import { RadioCard } from "./RadioCard";

const REASONS: { reason: MeshRemovalReason; label: string; detail: string }[] = [
  { reason: "retired", label: "Replaced or returned", detail: "the nodes it let in stay" },
  {
    reason: "revoked",
    label: "Lost or stolen",
    detail: "choose which of the nodes it let in stay",
  },
];

interface Choices {
  reason?: MeshRemovalReason;
  keep: string[];
  undo: string[];
}

interface Asked {
  choices: Choices;
  review: MeshReview;
}

/** What follows for the node. A host member removes nodes for itself alone. */
// spec: UI#mesh
function Consequence({ node, by }: { node: MeshNodeSummary; by: MeshNodeType | null }) {
  const subject = <NodeInText node={node} />;
  if (by === "host_member") {
    return <>This server cuts off {subject}, and no other node does.</>;
  }
  if (isDevice(node)) {
    return <>{subject} is cut off from the whole mesh. It needs a new invite to come back.</>;
  }
  return (
    <>
      This server cuts off {subject} at once. Each other server does once its own operator confirms.
      It needs a new invite to come back.
    </>
  );
}

interface ResultRow {
  node: MeshNodeSummary;
  /** Who did this to it, where that was not the node being removed. */
  by: string | null;
  result: string;
  action: ReactNode;
}

function Results({ title, all, rows }: { title: string; all: ReactNode; rows: ResultRow[] }) {
  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", mb: 1, gap: 1 }}>
        <Typography variant="subtitle1" sx={{ fontWeight: 600, flexGrow: 1 }}>
          {title}
        </Typography>
        {all}
      </Box>
      <TableContainer component={Paper} variant="outlined">
        <Table size="small" aria-label={title}>
          <TableHead>
            <TableRow>
              <TableCell>Node</TableCell>
              <TableCell>Result</TableCell>
              <TableCell />
            </TableRow>
          </TableHead>
          <TableBody>
            {rows.map(({ node, by, result, action }) => (
              <TableRow key={node.node_id}>
                <TableCell>
                  <NodeName node={node} />
                </TableCell>
                <TableCell>
                  {result}
                  {by && (
                    <Typography variant="caption" sx={{ display: "block", color: "text.secondary" }}>
                      {by}
                    </Typography>
                  )}
                </TableCell>
                <TableCell align="right">{action}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </TableContainer>
    </Box>
  );
}

function ChoiceButton({
  safe,
  disabled,
  label,
  onClick,
  children,
}: {
  /** Whether it goes back on what the removal would do. */
  safe: boolean;
  disabled: boolean;
  label?: string;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <Button
      variant="outlined"
      size="small"
      color={safe ? "warning" : "error"}
      disabled={disabled}
      aria-label={label}
      onClick={onClick}
    >
      {children}
    </Button>
  );
}

/** Removes a node once the operator has seen everything that would follow. */
// spec: UI#mesh
// spec: MTRU#revoking-a-signer
export function RemoveDialog({
  node,
  by,
  removal,
  onRemoved,
  onClose,
}: {
  node: MeshNodeSummary;
  /** The host's own node type. */
  by: MeshNodeType | null;
  /** Another host's removal of the node, whose choices are where to start. */
  removal?: MeshRemoval;
  onRemoved: () => void;
  onClose: () => void;
}) {
  const reviewing = useOiAction();
  const removing = useOiAction();
  const [asked, setAsked] = useState<Asked | null>(null);
  const [outdated, setOutdated] = useState(false);
  const loading = reviewing.loading || removing.loading;

  const ask = async (choices: Choices): Promise<MeshReview | null> => {
    const review = await reviewing.execute("/mesh/removals/review", {
      node: node.node_id,
      ...choices,
    });
    if (review === null) return null;
    setAsked({ choices, review: review as MeshReview });
    return review as MeshReview;
  };

  // spec: MTRU#removing-a-host-node
  const start: Choices | null = removal?.reason
    ? { reason: removal.reason, keep: removal.keep, undo: removal.undo }
    : isSigner(node.node_type)
      ? null
      : { keep: [], undo: [] };
  const begin = useRef(() => {
    if (start) void ask(start);
  });
  useEffect(() => begin.current(), []);

  const choose = (choices: Choices) => {
    setOutdated(false);
    void ask(choices);
  };

  const submit = async () => {
    if (!asked) return;
    const { choices, review } = asked;
    const made = await removing.execute("/mesh/removals/add", {
      node: node.node_id,
      ...choices,
      review: review.review,
    });
    if (made !== null) {
      onRemoved();
      return;
    }
    // spec: MSHM#removing-a-node
    const now = await ask(choices);
    if (now && now.review !== review.review) {
      removing.clearError();
      setOutdated(true);
    }
  };

  const { choices, review } = asked ?? { choices: null, review: null };
  const keep = (nodes: string[]) => {
    if (!choices || !review) return;
    // A removal made by a signer that is now kept is no longer there to undo.
    const undo = review.removed
      .filter((r) => choices.undo.includes(r.node_id) && !nodes.includes(r.removed_by.node_id))
      .map((r) => r.node_id);
    choose({ ...choices, keep: nodes, undo });
  };
  const undo = (nodes: string[]) => choices && choose({ ...choices, undo: nodes });

  const error = removing.error ?? reviewing.error;
  return (
    <Dialog open onClose={loading ? undefined : onClose} fullWidth maxWidth="md">
      <DialogTitle>Remove {nameOf(node)}?</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
          <Typography variant="body2">
            <Consequence node={node} by={by} />
          </Typography>
          {isSigner(node.node_type) && (
            <Box
              role="radiogroup"
              aria-label="Why it is being removed"
              sx={{ display: "grid", gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr" }, gap: 1 }}
            >
              {REASONS.map(({ reason, label, detail }) => (
                <RadioCard
                  key={reason}
                  name="reason"
                  label={label}
                  detail={detail}
                  checked={choices?.reason === reason}
                  disabled={loading}
                  onChoose={() => choose({ reason, keep: [], undo: [] })}
                />
              ))}
            </Box>
          )}
          {choices && review && review.admitted.length > 0 && (
            <Results
              title="Nodes it let in"
              all={
                <ChoiceButton
                  safe
                  disabled={loading || review.admitted.every((n) => n.kept)}
                  onClick={() => keep(review.admitted.map((n) => n.node_id))}
                >
                  Keep all
                </ChoiceButton>
              }
              rows={review.admitted.map((n) => ({
                node: n,
                by:
                  n.admitted_by.node_id === node.node_id
                    ? null
                    : `let in by ${nameOf(n.admitted_by)}`,
                result: n.kept ? "stays" : "removed",
                action: n.kept ? (
                  <ChoiceButton
                    safe={false}
                    disabled={loading}
                    label={`Remove ${nameOf(n)}`}
                    onClick={() => keep(choices.keep.filter((id) => id !== n.node_id))}
                  >
                    Remove
                  </ChoiceButton>
                ) : (
                  <ChoiceButton
                    safe
                    disabled={loading}
                    label={`Keep ${nameOf(n)}`}
                    onClick={() => keep([...choices.keep, n.node_id])}
                  >
                    Keep
                  </ChoiceButton>
                ),
              }))}
            />
          )}
          {choices && review && review.removed.length > 0 && (
            <Results
              title="Devices it removed"
              all={
                <ChoiceButton
                  safe
                  disabled={loading || review.removed.every((n) => n.undone)}
                  onClick={() => undo(review.removed.map((n) => n.node_id))}
                >
                  Undo all
                </ChoiceButton>
              }
              rows={review.removed.map((n) => {
                const stillRemoved = n.undone && !n.trusted_after;
                const by =
                  n.removed_by.node_id === node.node_id
                    ? null
                    : `removed by ${nameOf(n.removed_by)}`;
                return {
                  node: n,
                  by: stillRemoved ? "another node removed it too" : by,
                  result: n.undone && n.trusted_after ? "comes back" : "stays removed",
                  action: n.undone ? (
                    <ChoiceButton
                      safe={false}
                      disabled={loading}
                      label={`Leave ${nameOf(n)} removed`}
                      onClick={() => undo(choices.undo.filter((id) => id !== n.node_id))}
                    >
                      Leave removed
                    </ChoiceButton>
                  ) : (
                    <ChoiceButton
                      safe
                      disabled={loading}
                      label={`Undo the removal of ${nameOf(n)}`}
                      onClick={() => undo([...choices.undo, n.node_id])}
                    >
                      Undo
                    </ChoiceButton>
                  ),
                };
              })}
            />
          )}
          {/* Holds its place, so that what is being read does not move. */}
          <LinearProgress sx={{ visibility: loading ? "visible" : "hidden" }} />
          {outdated && (
            <Alert severity="warning">
              Nothing was removed, since the mesh has changed. Check the result again.
            </Alert>
          )}
          {error && <OiErrorAlert error={error} />}
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose} disabled={loading}>
          Cancel
        </Button>
        <SolidActionButton
          safety="dangerous"
          disabled={loading || !asked}
          onClick={() => void submit()}
        >
          Remove
        </SolidActionButton>
      </DialogActions>
    </Dialog>
  );
}
