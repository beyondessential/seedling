import { Alert, Box, Button, LinearProgress, TableCell, TableRow, Typography } from "@mui/material";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import type {
  MeshNodeSummary,
  MeshNodeType,
  MeshRemoval,
  MeshRemovalReason,
  MeshReview,
} from "../../lib/types";
import { ActionDialog } from "../ActionDialog";
import {
  isDevice,
  isSigner,
  listOf,
  More,
  nameOf,
  NodeInText,
  NodeName,
  ShowMore,
  TableSection,
  useRows,
} from "./nodes";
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

/** The nodes chosen, without `id` where it was among them and with it if not. */
function toggled(chosen: string[], id: string, was: boolean): string[] {
  return was ? chosen.filter((other) => other !== id) : [...chosen, id];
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
  if (node.node_type === null) {
    return (
      <>
        This server cuts off {subject} at once. Another server may wait for its own operator to
        confirm. It needs a new invite to come back.
      </>
    );
  }
  return (
    <>
      This server cuts off {subject} at once. Each other server does once its own operator confirms.
      It needs a new invite to come back.
    </>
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

interface Result {
  /** Who did this to it, where that was not the node being removed. */
  by: string | null;
  result: string;
}

/** What can be chosen for each of the nodes of a review. */
interface Choice<T> {
  /** What choosing one does. */
  verb: string;
  chosen: string[];
  isChosen: (node: T) => boolean;
  choose: (nodes: string[]) => void;
  disabled: boolean;
  /** What becomes of those that are not chosen. */
  otherwise: string;
  /** What the button of one says, and its name for those who cannot see its row. */
  button: (node: T) => { text: string; label: string };
}

/** What a removal does to some of the nodes, of which the server left some out. */
function Results<T extends MeshNodeSummary>({
  title,
  nodes,
  unlisted,
  result,
  choice,
}: {
  title: string;
  nodes: T[];
  unlisted: number;
  result: (node: T) => Result;
  choice?: Choice<T>;
}) {
  const rows = useRows(nodes);
  // None is chosen along with the others that the operator has no way to see.
  // spec: UI#mesh
  const together = unlisted > 0 ? rows.drawn : nodes;
  const more = rows.left + unlisted;
  const moreChosen = choice ? choice.chosen.length - rows.drawn.filter(choice.isChosen).length : 0;
  return (
    <Box>
      <TableSection
        title={title}
        heading="h3"
        action={
          choice && (
            <ChoiceButton
              safe
              disabled={choice.disabled || together.every(choice.isChosen)}
              onClick={() =>
                choice.choose([...new Set([...choice.chosen, ...together.map((n) => n.node_id)])])
              }
            >
              {choice.verb} {unlisted > 0 ? "these" : "all"}
            </ChoiceButton>
          )
        }
        columns={["Node", "Result"]}
        lastWidth={choice ? "auto" : null}
      >
        {rows.drawn.map((node) => {
          const { by, result: becomes } = result(node);
          const was = choice?.isChosen(node) ?? false;
          const button = choice?.button(node);
          return (
            <TableRow key={node.node_id}>
              <TableCell>
                <NodeName node={node} />
              </TableCell>
              <TableCell>
                {becomes}
                {by && (
                  <Typography variant="caption" sx={{ display: "block", color: "text.secondary" }}>
                    {by}
                  </Typography>
                )}
              </TableCell>
              {choice && button && (
                <TableCell align="right">
                  <ChoiceButton
                    safe={!was}
                    disabled={choice.disabled}
                    label={button.label}
                    onClick={() => choice.choose(toggled(choice.chosen, node.node_id, was))}
                  >
                    {button.text}
                  </ChoiceButton>
                </TableCell>
              )}
            </TableRow>
          );
        })}
      </TableSection>
      {/* spec: UI#mesh */}
      <More unlisted={more - moreChosen} result={choice?.otherwise} />
      <More unlisted={moreChosen} />
      <ShowMore of={title} rows={rows} />
    </Box>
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
  const noReasonId = useId();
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
    const kept = new Set(nodes);
    const gone = new Set(
      review.removed.filter((r) => kept.has(r.removed_by.node_id)).map((r) => r.node_id),
    );
    choose({ ...choices, keep: nodes, undo: choices.undo.filter((id) => !gone.has(id)) });
  };
  const undo = (nodes: string[]) => choices && choose({ ...choices, undo: nodes });

  return (
    <ActionDialog
      title={`Remove ${nameOf(node)}?`}
      submitLabel="Remove"
      safety="dangerous"
      maxWidth="md"
      pt={0}
      canSubmit={asked !== null}
      loading={loading}
      error={removing.error ?? reviewing.error}
      onSubmit={() => void submit()}
      onClose={onClose}
    >
      <Typography variant="body2">
        <Consequence node={node} by={by} />
      </Typography>
      {(isSigner(node.node_type) || node.node_type === null) && (
        <Box
          role="radiogroup"
          aria-label="Why it is being removed"
          aria-describedby={node.node_type === null ? noReasonId : undefined}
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
      {node.node_type === null && (
        <Typography id={noReasonId} variant="body2" sx={{ color: "text.secondary" }}>
          If you choose neither, it counts as lost or stolen.
        </Typography>
      )}
      {/* spec: UI#mesh */}
      {review?.node_is_unread &&
        choices?.reason !== "retired" &&
        (node.node_type === null || isSigner(node.node_type)) && (
          <Typography variant="body2">
            What it let in and removed isn’t settled here. A server on a newer version can settle it,
            so remove it there instead if you have one.
          </Typography>
        )}
      {/* spec: MSHM#listing-removals */}
      {removal && removal.choices_unlisted > 0 && (
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          {listOf(removal.signers.slice(0, 1))} kept or brought back{" "}
          {removal.choices_unlisted.toLocaleString()} more, not chosen here.
        </Typography>
      )}
      {/* spec: MTRU#retired-and-revoked-signers */}
      {choices && review && review.unread.length > 0 && (
        <Results
          title="Nodes it let in with a newer version"
          nodes={review.unread}
          unlisted={review.unread_unlisted}
          result={() => ({
            by: null,
            result:
              choices.reason === "retired"
                ? "stays only where another server lets it in again or takes it over"
                : "stays only where another server lets it in again",
          })}
        />
      )}
      {choices && review && review.admitted.length > 0 && (
        <Results
          title="Nodes it let in"
          nodes={review.admitted}
          unlisted={review.admitted_unlisted}
          result={(n) => ({
            by:
              n.admitted_by.node_id === node.node_id ? null : `let in by ${nameOf(n.admitted_by)}`,
            result: n.kept ? "stays" : "removed",
          })}
          choice={{
            verb: "Keep",
            chosen: choices.keep,
            isChosen: (n) => n.kept,
            choose: keep,
            disabled: loading,
            otherwise: "removed",
            button: (n) => {
              const text = n.kept ? "Remove" : "Keep";
              return { text, label: `${text} ${nameOf(n)}` };
            },
          }}
        />
      )}
      {choices && review && review.removed.length > 0 && (
        <Results
          title="Nodes it removed"
          nodes={review.removed}
          unlisted={review.removed_unlisted}
          result={(n) => {
            const comesBack = n.undone && n.trusted_after;
            const by =
              n.removed_by.node_id === node.node_id ? null : `removed by ${nameOf(n.removed_by)}`;
            return {
              by: n.undone && !comesBack ? "another node removed it too" : by,
              result: comesBack ? "comes back" : "stays removed",
            };
          }}
          choice={{
            verb: "Undo",
            chosen: choices.undo,
            isChosen: (n) => n.undone,
            choose: undo,
            disabled: loading,
            otherwise: "staying removed",
            button: (n) =>
              n.undone
                ? { text: "Leave removed", label: `Leave ${nameOf(n)} removed` }
                : { text: "Undo", label: `Undo the removal of ${nameOf(n)}` },
          }}
        />
      )}
      {/* Holds its place, so that what is being read does not move. */}
      <LinearProgress sx={{ visibility: loading ? "visible" : "hidden" }} />
      {outdated && (
        <Alert severity="warning">
          Nothing was removed, since the mesh has changed. Check the result again.
        </Alert>
      )}
    </ActionDialog>
  );
}
