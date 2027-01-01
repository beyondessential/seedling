import AddIcon from "@mui/icons-material/Add";
import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Alert,
  AlertTitle,
  Box,
  CircularProgress,
  Divider,
  Paper,
  Stack,
  Typography,
} from "@mui/material";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import {
  IconActionButton,
  OutlinedActionButton,
  SolidActionButton,
} from "../components/ActionButton";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { AddressesDialog } from "../components/mesh/AddressesDialog";
import { ConnectionLogButton, ExposedServices } from "../components/mesh/ExposedServices";
import { HostPanel, type Departed } from "../components/mesh/HostPanel";
import { InviteDialog } from "../components/mesh/InviteDialog";
import { JoinDialog, JoinOutcome, JoinPanel, useJoin } from "../components/mesh/JoinDialog";
import { listOf, Mono, mono, nameOf } from "../components/mesh/nodes";
import { RelayedTable } from "../components/mesh/RelayedTable";
import { useRelayedRead } from "../components/mesh/RelayingDialog";
import { InvitesTable, NodeTables } from "../components/mesh/NodeTables";
import { RemoveDialog } from "../components/mesh/RemoveDialog";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useDialogAction } from "../hooks/useDialogAction";
import { useEventRefresh } from "../hooks/useEventRefresh";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import { EVENT_KINDS } from "../lib/events";
import type {
  MeshExposedService,
  MeshInvite,
  MeshNode,
  MeshNodes,
  MeshNodeSummary,
  MeshRelayedPair,
  MeshRemoval,
  MeshRemovals,
  MeshStatus,
  RunningMesh,
  SeedlingEvent,
  StoppedMesh,
} from "../lib/types";

/** Routes come and go without an event. */
const REFRESH_MS = 10_000;

const NO_NODES: MeshNodes = { nodes: [], unlisted: 0 };

const MESH_EVENTS: ReadonlySet<string> = new Set(EVENT_KINDS.Mesh);

// spec: UI#mesh
export default function Mesh() {
  const status = useOiQuery<MeshStatus>("/mesh/status", {});
  const { data, loading, error, refetch } = status;
  // Kept here, since the host is out of reach for a moment as it leaves.
  const [departed, setDeparted] = useState<Departed | null>(null);
  return data?.state === "running" ? (
    <Running
      status={data}
      loading={loading}
      error={error}
      refetchStatus={refetch}
      departed={departed}
      onDeparted={setDeparted}
    />
  ) : (
    <Page
      loading={loading}
      onRefresh={refetch}
      // The log can be read while the node cannot.
      actions={data && data.state !== "unavailable" && <ConnectionLogButton />}
    >
      {error && <OiErrorAlert error={error} />}
      {loading && !data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {data && <NotRunning status={data} refetch={refetch} />}
    </Page>
  );
}

function Page({
  loading,
  onRefresh,
  actions,
  children,
}: {
  loading: boolean;
  onRefresh: () => void;
  actions?: ReactNode;
  children: ReactNode;
}) {
  useEventRefresh(
    onRefresh,
    useCallback((ev: SeedlingEvent) => MESH_EVENTS.has(ev.type), []),
  );
  useEffect(() => {
    const id = setInterval(onRefresh, REFRESH_MS);
    return () => clearInterval(id);
  }, [onRefresh]);
  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", flexWrap: "wrap", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Mesh
        </Typography>
        <IconActionButton safety="read" tooltip="Refresh" onClick={onRefresh} disabled={loading}>
          <RefreshIcon />
        </IconActionButton>
        {actions}
      </Box>
      {children}
    </Box>
  );
}

const STOPPED: Record<StoppedMesh["state"], string> = {
  unreadable: "This host’s mesh identity cannot be read",
  unusable: "This version of Seedling cannot use the host’s mesh state",
  unavailable: "The mesh process cannot be reached",
};

/** What the page shows in place of everything else while there is no node to
 *  show. */
// spec: UI#mesh
function NotRunning({ status, refetch }: { status: StoppedMesh; refetch: () => void }) {
  const discard = useDialogAction<true>(refetch);
  const isUnreadable = status.state === "unreadable";
  return (
    <>
      <Alert
        severity="error"
        sx={actedOn}
        action={
          isUnreadable && (
            <OutlinedActionButton
              safety="dangerous"
              size="small"
              onClick={() => discard.open(true)}
            >
              Discard
            </OutlinedActionButton>
          )
        }
      >
        <AlertTitle>
          {STOPPED[status.state]}
        </AlertTitle>
        <Box component="span" sx={{ ...mono, overflowWrap: "anywhere" }}>
          {status.problem}
        </Box>
      </Alert>
      {discard.on && (
        <ConfirmDialog
          title="Discard this host’s mesh identity?"
          consequence="The host begins a new mesh of one, as a new node. It needs a ticket to join its old mesh again."
          confirmLabel="Discard"
          safety="dangerous"
          onConfirm={() => void discard.run("/mesh/discard", {})}
          {...discard.dialog}
        />
      )}
    </>
  );
}

/** An alert whose controls go under its text where there is no room beside it. */
const actedOn = {
  alignItems: "center",
  flexWrap: { xs: "wrap", sm: "nowrap" },
  "& .MuiAlert-message": { flex: { xs: "1 1 200px", sm: "1 1 0" }, minWidth: 0, overflowWrap: "anywhere" },
  "& .MuiAlert-action": { pt: 0, mr: 0 },
};

function Running({
  status,
  loading,
  error,
  refetchStatus,
  departed,
  onDeparted,
}: {
  status: RunningMesh;
  loading: boolean;
  error: ReturnType<typeof useOiQuery>["error"];
  refetchStatus: () => void;
  departed: Departed | null;
  onDeparted: (departed: Departed | null) => void;
}) {
  const nodes = useOiQuery<MeshNodes>("/mesh/nodes/list", {});
  const invites = useOiQuery<MeshInvite[]>("/mesh/invites/list", {});
  const removals = useOiQuery<MeshRemovals>("/mesh/removals/list", {});
  const services = useOiQuery<MeshExposedService[]>("/mesh/services/list", {});
  const relayed = useOiQuery<MeshRelayedPair[]>("/mesh/relaying/list", {});
  const { refetch: refetchNodes } = nodes;
  const { refetch: refetchInvites } = invites;
  const { refetch: refetchRemovals } = removals;
  const { refetch: refetchServices } = services;
  const { refetch: refetchRelayed } = relayed;
  const relayedRead = useRelayedRead(relayed);
  const refresh = useCallback(() => {
    refetchStatus();
    refetchNodes();
    refetchInvites();
    refetchRemovals();
    refetchServices();
    refetchRelayed();
  }, [
    refetchStatus,
    refetchNodes,
    refetchInvites,
    refetchRemovals,
    refetchServices,
    refetchRelayed,
  ]);

  const joining = useJoin(refresh);
  const [inviting, setInviting] = useState(false);
  const [addressing, setAddressing] = useState<MeshNode | null>(null);
  const [removing, setRemoving] = useState<MeshNodeSummary | null>(null);

  const undecided = (removals.data?.removals ?? []).filter(
    (r) => r.state === "pending" || r.state === "dismissed",
  );
  // spec: UI#mesh
  const canInvite = status.node_type === "host_signer";
  const inviteButton = canInvite && (
    <SolidActionButton
      safety="write"
      size="small"
      startIcon={<AddIcon />}
      onClick={() => setInviting(true)}
    >
      New invite
    </SolidActionButton>
  );
  const errors = [
    error,
    nodes.error,
    invites.error,
    removals.error,
    services.error,
    relayed.error,
  ].filter((e) => e !== null);

  return (
    <Page
      loading={loading}
      onRefresh={refresh}
      actions={
        !status.alone && (
          <>
            <OutlinedActionButton safety="write" size="small" onClick={joining.start}>
              Join with a ticket
            </OutlinedActionButton>
            {inviteButton}
          </>
        )
      }
    >
      <Stack spacing={2} sx={{ mb: 4, "&:empty": { display: "none" } }}>
        {undecided
          .filter((removal) => removal.state === "pending")
          .map((removal) => (
            <PendingRemoval
              key={removal.node.node_id}
              removal={removal}
              onRemove={() => setRemoving(removal.node)}
              onKept={refresh}
            />
          ))}
        {departed && <DepartedAlert departed={departed} onClose={() => onDeparted(null)} />}
        {errors.map((e) => (
          <OiErrorAlert key={e.method} error={e} />
        ))}
      </Stack>
      <Stack spacing={4} divider={<Divider />}>
        <HostPanel
          status={status}
          // spec: MSHM#setting-how-the-host-relays
          relayed={relayedRead}
          onChanged={refresh}
          onDeparted={onDeparted}
        />
        {Array.isArray(relayedRead) && relayedRead.length > 0 && (
          <RelayedTable pairs={relayedRead} heading="Relaying for" carried />
        )}
        {status.alone ? (
          <Box
            sx={{ display: "grid", gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr" }, gap: 2 }}
          >
            <Paper variant="outlined" sx={{ p: 2 }}>
              <Stack spacing={1.5} sx={{ alignItems: "flex-start" }}>
                <Typography variant="subtitle1" sx={{ fontWeight: 600 }}>
                  Invite another node
                </Typography>
                {inviteButton}
              </Stack>
            </Paper>
            <JoinPanel joining={joining} />
          </Box>
        ) : (
          !!nodes.data?.nodes.length && (
            <NodeTables nodes={nodes.data} onAddresses={setAddressing} onRemove={setRemoving} />
          )
        )}
        <ExposedServices
          services={services.data}
          nodes={nodes.data ?? NO_NODES}
          alone={status.alone}
          onChanged={refresh}
        />
        {!!invites.data?.length && <InvitesTable invites={invites.data} onChanged={refresh} />}
      </Stack>

      {inviting && (
        <InviteDialog status={status} onIssued={refresh} onClose={() => setInviting(false)} />
      )}
      {joining.result ? (
        <JoinOutcome joining={joining} result={joining.result} />
      ) : (
        joining.open && <JoinDialog joining={joining} />
      )}
      {addressing && (
        <AddressesDialog
          node={addressing}
          onSaved={() => {
            setAddressing(null);
            refresh();
          }}
          onClose={() => setAddressing(null)}
        />
      )}
      {removing && (
        <RemoveDialog
          node={removing}
          by={status.node_type}
          removal={undecided.find((r) => r.node.node_id === removing.node_id)}
          onRemoved={() => {
            setRemoving(null);
            refresh();
          }}
          onClose={() => setRemoving(null)}
        />
      )}
    </Page>
  );
}

// spec: UI#mesh
function PendingRemoval({
  removal,
  onRemove,
  onKept,
}: {
  removal: MeshRemoval;
  onRemove: () => void;
  onKept: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const { node, signers, signers_unlisted } = removal;
  const has = signers.length + signers_unlisted === 1 ? "has" : "have";
  const keep = async () => {
    if ((await execute("/mesh/removals/dismiss", { node: node.node_id })) !== null) onKept();
  };
  return (
    <>
      <Alert
        severity="warning"
        sx={actedOn}
        action={
          <Stack direction="row" spacing={1}>
            <OutlinedActionButton
              safety="dangerous"
              size="small"
              disabled={loading}
              onClick={() => void keep()}
            >
              Keep it
            </OutlinedActionButton>
            <SolidActionButton safety="dangerous" size="small" onClick={onRemove}>
              Remove…
            </SolidActionButton>
          </Stack>
        }
      >
        <strong>
          {listOf(signers, signers_unlisted)} {has} removed {nameOf(node)}.
        </strong>
        <div>
          This server still trusts{" "}
          <Mono>{node.mesh_name}</Mono>
          . Remove it here too?
        </div>
      </Alert>
      {error && <OiErrorAlert error={error} />}
    </>
  );
}

/** Which other servers know that a node of this host is gone. */
// spec: MSHM#leaving
function DepartedAlert({ departed, onClose }: { departed: Departed; onClose: () => void }) {
  const {
    gone,
    told: { told, told_unlisted },
  } = departed;
  if (told === null) {
    return (
      <Alert severity="warning" onClose={onClose}>
        No other server was told that {gone}, since another machine uses the same identity.
      </Alert>
    );
  }
  if (told.length === 0) {
    return (
      <Alert severity="warning" onClose={onClose}>
        No other server knows that {gone}, since none could be reached. They go on listing it as
        unreachable.
      </Alert>
    );
  }
  return (
    <Alert severity="success" onClose={onClose}>
      {listOf(told, told_unlisted)} {told.length + told_unlisted === 1 ? "knows" : "know"} that {gone}.
    </Alert>
  );
}
