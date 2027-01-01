import EditIcon from "@mui/icons-material/Edit";
import { Box, Paper, TextField, Typography } from "@mui/material";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { useDialogAction } from "../../hooks/useDialogAction";
import { useOiAction } from "../../hooks/useOiAction";
import { formatBitsPerSecond, formatRateOfLimit } from "../../lib/metricUnits";
import { formatRelative } from "../../lib/relative";
import type {
  MeshIdentity,
  MeshLeaveResult,
  MeshRelaying,
  RunningMesh,
} from "../../lib/types";
import { IconActionButton, OutlinedActionButton } from "../ActionButton";
import { ActionDialog } from "../ActionDialog";
import { ConfirmDialog } from "../ConfirmDialog";
import { OiErrorAlert } from "../OiErrorAlert";
import { listOf, Mono, mono, TYPE_NAMES } from "./nodes";
import { RelayingDialog, type RelayedRead } from "./RelayingDialog";

type Open =
  | "description"
  | "names"
  | "drop-secret"
  | "add-identity"
  | "leave"
  | "relaying"
  | { giveUp: MeshIdentity };

/** Who heard that a node of this host is gone, for the page to show. */
export interface Departed {
  /** What has happened, to go in a sentence about who was told of it. */
  gone: string;
  told: MeshLeaveResult;
}

function Row({
  term,
  children,
  action,
}: {
  term: string;
  children: ReactNode;
  action?: ReactNode;
}) {
  return (
    <Box
      sx={{
        display: { xs: "grid", sm: "contents" },
        gridTemplate: '"term action" "value value" / 1fr auto',
        alignItems: "center",
      }}
    >
      <Typography
        component="dt"
        variant="body2"
        sx={{ color: "text.secondary", gridArea: { xs: "term", sm: "auto" } }}
      >
        {term}
      </Typography>
      <Typography
        component="dd"
        variant="body2"
        sx={{
          m: 0,
          minWidth: 0,
          overflowWrap: "anywhere",
          gridArea: { xs: "value", sm: "auto" },
        }}
      >
        {children}
      </Typography>
      <Box
        component="dd"
        sx={{
          m: 0,
          display: "flex",
          justifyContent: "flex-end",
          gap: 1,
          minHeight: { sm: 30 },
          gridArea: { xs: "action", sm: "auto" },
        }}
      >
        {action}
      </Box>
    </Box>
  );
}

function Edit({ what, onClick }: { what: string; onClick: () => void }) {
  return (
    <IconActionButton safety="write" tooltip={`Edit ${what}`} onClick={onClick}>
      <EditIcon fontSize="small" />
    </IconActionButton>
  );
}

/** When the stealth secret last changed, and what still goes by the old one. */
// spec: UI#mesh
function secretState(status: RunningMesh): string {
  const changed = status.secret_changed_at
    ? `Changed ${formatRelative(status.secret_changed_at)}`
    : "Changed at an unknown time";
  const { secret_behind: behind, secret_behind_unlisted: unlisted } = status;
  if (behind.length > 0) {
    const has = behind.length + unlisted === 1 ? "has" : "have";
    return `${changed}, ${listOf(behind, unlisted)} still ${has} the old one`;
  }
  return status.former_secrets ? `${changed}, the old one still works` : changed;
}

/** Whether the host relays for other nodes, and how fast it is doing so. */
// spec: UI#mesh
function relayingState(relaying: MeshRelaying): string {
  if (!relaying.enabled) return "Off";
  const rate =
    relaying.limit === null
      ? formatBitsPerSecond(relaying.rate)
      : formatRateOfLimit(relaying.rate, relaying.limit);
  return `On, ${rate} in use`;
}

/** The host's own node, and what can be changed about it. */
// spec: UI#mesh
export function HostPanel({
  status,
  relayed,
  onChanged,
  onDeparted,
}: {
  status: RunningMesh;
  relayed: RelayedRead;
  onChanged: () => void;
  onDeparted: (departed: Departed) => void;
}) {
  const [text, setText] = useState("");
  const { on, open, run, dialog } = useDialogAction<Open>(onChanged);
  const direct = useOiAction();

  // Turning relaying on or off swaps the row's control for another, which
  // would drop the focus of whoever pressed the one that goes.
  const relayingControl = useRef<HTMLSpanElement>(null);
  const turnedTo = useRef<boolean | null>(null);
  useEffect(() => {
    if (turnedTo.current !== status.relaying.enabled || on === "relaying") return;
    turnedTo.current = null;
    if (document.activeElement === document.body) {
      relayingControl.current?.querySelector("button")?.focus();
    }
  });
  const turnOn = async () => {
    if ((await direct.execute("/mesh/relaying/set", { enabled: true })) === null) return;
    turnedTo.current = true;
    onChanged();
  };

  const show = (next: Open, initial = "") => {
    setText(initial);
    open(next);
  };
  const depart = async (gone: string, method: string, params: unknown) => {
    const left = await run(method, params);
    if (left !== null) onDeparted({ gone, told: left as MeshLeaveResult });
  };
  const change = async (method: string, params: unknown) => {
    if ((await direct.execute(method, params)) !== null) onChanged();
  };

  const isSigner = status.node_type === "host_signer";
  const primary = status.identities.find((identity) => identity.primary);
  const others = status.identities.filter((identity) => !identity.primary);
  const giveUp = typeof on === "object" ? on?.giveUp : undefined;

  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", mb: 1, gap: 1 }}>
        <Typography variant="subtitle1" sx={{ fontWeight: 600, flexGrow: 1 }}>
          This host
        </Typography>
        {!status.alone && (
          <OutlinedActionButton safety="dangerous" size="small" onClick={() => show("leave")}>
            Leave
          </OutlinedActionButton>
        )}
      </Box>
      <Paper variant="outlined" sx={{ p: 2 }}>
        <Box
          component="dl"
          sx={{
            display: "grid",
            gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "160px minmax(0, 1fr) auto" },
            columnGap: 2,
            rowGap: 1,
            alignItems: "center",
            m: 0,
          }}
        >
          <Row
            term="Description"
            action={
              <Edit
                what="description"
                onClick={() => show("description", status.description ?? "")}
              />
            }
          >
            {status.description ?? "—"}
          </Row>
          <Row term="Mesh name">
            <Mono>{primary?.mesh_name}</Mono>
          </Row>
          <Row term="Node type">{status.node_type ? TYPE_NAMES[status.node_type] : "unknown"}</Row>
          {status.canopy_nodes.length > 0 && (
            <Row term="Environment">
              {listOf(status.canopy_nodes, status.canopy_nodes_unlisted)}
            </Row>
          )}
          <Row
            term="DNS names"
            action={
              <Edit what="DNS names" onClick={() => show("names", status.names.join("\n"))} />
            }
          >
            {status.names.length > 0 ? (
              <Mono>{status.names.join(", ")}</Mono>
            ) : (
              "—"
            )}
          </Row>
          {!status.alone && (
            <Row
              term="Stealth secret"
              action={
                isSigner && (
                  <>
                    <OutlinedActionButton
                      safety="write"
                      size="small"
                      disabled={direct.loading}
                      onClick={() => void change("/mesh/secret/rotate", {})}
                    >
                      Rotate
                    </OutlinedActionButton>
                    {status.former_secrets > 0 && (
                      <OutlinedActionButton
                        safety="dangerous"
                        size="small"
                        onClick={() => show("drop-secret")}
                      >
                        Drop old secret
                      </OutlinedActionButton>
                    )}
                  </>
                )
              }
            >
              {secretState(status)}
            </Row>
          )}
          <Row
            term="Relaying"
            action={
              <Box component="span" ref={relayingControl} sx={{ display: "contents" }}>
                {status.relaying.enabled ? (
                  <Edit what="relaying" onClick={() => show("relaying")} />
                ) : (
                  <OutlinedActionButton
                    safety="write"
                    size="small"
                    disabled={direct.loading}
                    onClick={() => void turnOn()}
                  >
                    Turn on
                  </OutlinedActionButton>
                )}
              </Box>
            }
          >
            {relayingState(status.relaying)}
          </Row>
          {others.map((identity, i) => (
            <Row
              key={identity.node_id}
              term={i === 0 ? "Other identities" : ""}
              action={
                <>
                  <OutlinedActionButton
                    safety="write"
                    size="small"
                    disabled={direct.loading}
                    onClick={() =>
                      void change("/mesh/identities/make-primary", { node_id: identity.node_id })
                    }
                  >
                    Make primary
                  </OutlinedActionButton>
                  <OutlinedActionButton
                    safety="dangerous"
                    size="small"
                    onClick={() => show({ giveUp: identity })}
                  >
                    Give up
                  </OutlinedActionButton>
                </>
              }
            >
              <Mono>{identity.mesh_name}</Mono>
              {identity.node_type !== status.node_type && identity.node_type && (
                <Typography variant="caption" sx={{ color: "text.secondary", display: "block" }}>
                  {TYPE_NAMES[identity.node_type]}
                </Typography>
              )}
            </Row>
          ))}
          <Row
            term={others.length > 0 ? "" : "Other identities"}
            action={
              <OutlinedActionButton
                safety="write"
                size="small"
                disabled={direct.loading}
                onClick={() =>
                  // spec: MSHM#identities
                  isSigner ? void change("/mesh/identities/add", {}) : show("add-identity")
                }
              >
                Add
              </OutlinedActionButton>
            }
          >
            {others.length > 0 ? "" : "—"}
          </Row>
        </Box>
      </Paper>
      {direct.error && (
        <Box sx={{ mt: 1 }}>
          <OiErrorAlert error={direct.error} />
        </Box>
      )}

      {on === "description" && (
        <ActionDialog
          title="Description"
          submitLabel="Save"
          safety="write"
          onSubmit={() => void run("/mesh/describe", { description: text.trim() || null })}
          {...dialog}
        >
          <TextField
            label="Description"
            fullWidth
            autoFocus
            value={text}
            onChange={(e) => setText(e.target.value)}
          />
        </ActionDialog>
      )}
      {on === "names" && (
        <ActionDialog
          title="DNS names"
          submitLabel="Save"
          safety="write"
          onSubmit={() =>
            void run("/mesh/names", { names: text.split(/[\s,]+/).filter(Boolean) })
          }
          {...dialog}
        >
          <TextField
            label="DNS names"
            fullWidth
            autoFocus
            multiline
            minRows={2}
            helperText="Other servers try these to reach this one. One on each line."
            value={text}
            onChange={(e) => setText(e.target.value)}
            slotProps={{ htmlInput: { style: mono } }}
          />
        </ActionDialog>
      )}
      {on === "add-identity" && (
        <ActionDialog
          title="Add an identity"
          submitLabel="Add"
          safety="write"
          canSubmit={text.trim() !== ""}
          onSubmit={() => void run("/mesh/identities/add", { ticket: text.trim() })}
          {...dialog}
        >
          <TextField
            label="Ticket"
            fullWidth
            multiline
            minRows={3}
            helperText="From a server of this mesh that can let others in."
            value={text}
            onChange={(e) => setText(e.target.value)}
            slotProps={{ htmlInput: { style: { ...mono, fontSize: "0.875rem" } } }}
          />
        </ActionDialog>
      )}
      {on === "relaying" && (
        <RelayingDialog
          relaying={status.relaying}
          relayed={relayed}
          onChanged={onChanged}
          onTurnedOff={() => (turnedTo.current = false)}
          onClose={dialog.onClose}
        />
      )}
      {on === "drop-secret" && (
        <ConfirmDialog
          title="Drop the old stealth secret?"
          confirmLabel="Drop"
          safety="dangerous"
          // spec: MSHM#rotating-the-stealth-secret
          consequence={
            status.secret_behind.length > 0
              ? `${listOf(status.secret_behind, status.secret_behind_unlisted)} may not have the current one. A node that has not got it by then needs a new invite to come back.`
              : "Every node has the current one."
          }
          onConfirm={() => void run("/mesh/secret/end-former", {})}
          {...dialog}
        />
      )}
      {on === "leave" && (
        <ConfirmDialog
          title="Leave the mesh?"
          confirmLabel="Leave"
          safety="dangerous"
          consequence="This server is cut off from the whole mesh, and begins one of its own. It needs a new invite to come back."
          onConfirm={() => void depart("this server has left", "/mesh/leave", {})}
          {...dialog}
        />
      )}
      {giveUp && (
        <ConfirmDialog
          title="Give this identity up?"
          confirmLabel="Give up"
          safety="dangerous"
          consequence={
            <>
              <Mono>{giveUp.mesh_name}</Mono>{" "}
              stops working for good.
            </>
          }
          onConfirm={() =>
            void depart("this server gave an identity up", "/mesh/identities/give-up", {
              node_id: giveUp.node_id,
            })
          }
          {...dialog}
        />
      )}
    </Box>
  );
}
