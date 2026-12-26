import ArticleIcon from "@mui/icons-material/Article";
import PublishIcon from "@mui/icons-material/Publish";
import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Box,
  Chip,
  CircularProgress,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Typography,
} from "@mui/material";
import { useCallback, useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { IconActionButton } from "../components/ActionButton";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { MetricGraph } from "../components/MetricGraph";
import { MetricGroup, MetricsSection } from "../components/MetricsSection";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import { PROXY_GRAPHS, RESOLVER_GRAPHS } from "../lib/metricGraphs";
import { formatRelative } from "../lib/relative";
import type { InfraComponent, InfraComponentKey, InfraInstance, InfraStatus } from "../lib/types";

const REFRESH_MS = 10_000;

const COMPONENTS: [InfraComponentKey, string][] = [
  ["proxy", "Proxy"],
  ["resolver", "Resolver"],
  ["nat64", "NAT64"],
  ["daemon", "Daemon"],
  ["web", "Web"],
  ["mesh", "Mesh"],
];

const STATE_COLORS: Record<
  NonNullable<InfraComponent["state"]>,
  "success" | "info" | "warning" | "default"
> = {
  running: "success",
  upgrading: "info",
  stopped: "warning",
  inactive: "default",
  disconnected: "warning",
};

const secondary = { color: "text.secondary" };
const mono = { fontFamily: "monospace" };
const startedCell = { ...secondary, whiteSpace: "nowrap" };
const softwareCell = { minWidth: 240 };
const imageLine = { ...secondary, ...mono, display: "block", overflowWrap: "anywhere" } as const;

// What the daemon could not determine reads as that, never as stopped or none.
// spec: UI#infrastructure
const UNKNOWN = <Chip size="small" label="unknown" />;

/** An image reference with its digest shortened, as other digests are shown. */
function shortImage(image: string): string {
  return image.replace(/(@sha256:[0-9a-f]{12})[0-9a-f]+$/, "$1");
}

function StateChip({ state }: { state: InfraComponent["state"] }) {
  if (state === null) return UNKNOWN;
  return <Chip size="small" label={state} color={STATE_COLORS[state]} />;
}

function ServingChip({ component, instance }: { component: InfraComponent; instance: InfraInstance }) {
  if (instance.serving === null) return UNKNOWN;
  if (instance.serving) return <Chip size="small" label="serving" color="success" />;
  // An upgrade ends on the component's own image, so an instance of it that is
  // not serving is the replacement.
  return instance.image === component.image ? (
    <Chip size="small" label="starting" color="info" />
  ) : (
    <Chip size="small" label="not serving" />
  );
}

/** What an instance runs, which can be another version or image than its
 *  component's. */
function InstanceSoftware({ component, instance }: { component: InfraComponent; instance?: InfraInstance }) {
  const { version, image } = instance ?? component;
  return (
    <>
      {component.software} {version ?? "of an unknown version"}
      {image && (
        <Typography component="span" variant="caption" sx={imageLine} title={image}>
          {shortImage(image)}
        </Typography>
      )}
    </>
  );
}

function Started({ instance }: { instance: InfraInstance }) {
  const at = instance.started_at;
  if (at === null) return <>unknown</>;
  return <span title={new Date(at).toLocaleString()}>{formatRelative(at)}</span>;
}

// spec: UI#infrastructure
function ComponentRows({
  id,
  label,
  component,
  note,
  outdated,
  onReplace,
}: {
  id: InfraComponentKey;
  label: string;
  component: InfraComponent;
  note: string | null;
  outdated: boolean;
  onReplace: () => void;
}) {
  const navigate = useNavigate();
  const { instances } = component;
  const several = instances !== null && instances.length > 1;
  const only = instances?.length === 1 ? instances[0] : undefined;
  const from = instances?.find((i) => i.serving && i.version !== component.version)?.version;
  const absent = instances === null ? "unknown" : "—";

  return (
    <>
      <TableRow>
        <TableCell>{label}</TableCell>
        <TableCell>
          <StateChip state={component.state} />
        </TableCell>
        <TableCell sx={softwareCell}>
          {several ? (
            <>
              {component.software} {from && `${from} → `}
              {component.version ?? "of an unknown version"}
            </>
          ) : (
            <InstanceSoftware component={component} instance={only} />
          )}
          {note && (
            <Typography variant="caption" sx={{ ...secondary, display: "block" }}>
              {note}
            </Typography>
          )}
        </TableCell>
        <TableCell sx={only?.name ? mono : secondary}>{only ? (only.name ?? "—") : absent}</TableCell>
        <TableCell sx={startedCell}>{only ? <Started instance={only} /> : absent}</TableCell>
        <TableCell align="right" sx={{ whiteSpace: "nowrap" }}>
          {outdated && (
            <IconActionButton
              safety="dangerous"
              tooltip="Replace the mesh process"
              onClick={onReplace}
            >
              <PublishIcon fontSize="small" />
            </IconActionButton>
          )}
          <IconActionButton
            safety="read"
            tooltip={`View ${label} logs`}
            onClick={() => navigate(`/infra/${id}/logs`)}
          >
            <ArticleIcon fontSize="small" />
          </IconActionButton>
        </TableCell>
      </TableRow>
      {several &&
        instances.map((instance, i) => (
          <TableRow key={instance.name ?? i}>
            <TableCell sx={{ ...mono, pl: 5 }}>{instance.name ?? i + 1}</TableCell>
            <TableCell>
              <ServingChip component={component} instance={instance} />
            </TableCell>
            <TableCell sx={softwareCell}>
              <InstanceSoftware component={component} instance={instance} />
            </TableCell>
            <TableCell />
            <TableCell sx={startedCell}>
              <Started instance={instance} />
            </TableCell>
            <TableCell />
          </TableRow>
        ))}
    </>
  );
}

/** How the running mesh process is behind what the host has installed, and what
 *  replacing it would do. */
// spec: UI#infrastructure
function outdatedMesh(status: InfraStatus | null): { shown: string; replacing: string } | null {
  const running = status?.mesh.instances?.[0];
  const installed = status?.mesh.version;
  if (running?.version && installed && running.version !== installed) {
    return {
      shown: `${installed} installed`,
      replacing: `Version ${installed} takes over from ${running.version}.`,
    };
  }
  const libraries = running?.replaced_libraries;
  if (libraries?.length) {
    const have = libraries.length === 1 ? "has" : "have";
    return {
      shown: `${libraries.join(", ")} ${have} been updated since it started`,
      replacing: `The new process uses the updated ${libraries.join(", ")}.`,
    };
  }
  return null;
}

/** What to say where a running mesh process can't tell whether it's behind. */
// spec: UI#infrastructure
function unknownLibraries(status: InfraStatus): string | null {
  const running = status.mesh.instances?.[0];
  return running?.replaced_libraries === null ? "library updates unknown" : null;
}

// spec: UI#infrastructure
export default function Infrastructure() {
  const { data, loading, error, refetch } = useOiQuery<InfraStatus>("/infra/status", {});
  const [metricsRefresh, setMetricsRefresh] = useState(0);
  const replace = useOiAction();
  const [replacing, setReplacing] = useState(false);
  const outdated = outdatedMesh(data);

  const refresh = useCallback(() => {
    refetch();
    setMetricsRefresh((n) => n + 1);
  }, [refetch]);

  useEffect(() => {
    const id = setInterval(refresh, REFRESH_MS);
    return () => clearInterval(id);
  }, [refresh]);

  const submitReplace = async () => {
    if ((await replace.execute("/mesh/process/replace", {})) === null) return;
    setReplacing(false);
    refetch();
  };

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Infrastructure
        </Typography>
        <IconActionButton safety="read" tooltip="Refresh" onClick={refresh}>
          <RefreshIcon />
        </IconActionButton>
      </Box>
      {error && <OiErrorAlert error={error} />}
      {loading && !data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {data && (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>Component</TableCell>
                <TableCell>Status</TableCell>
                <TableCell>Software</TableCell>
                <TableCell>Instance</TableCell>
                <TableCell>Started</TableCell>
                <TableCell />
              </TableRow>
            </TableHead>
            <TableBody>
              {COMPONENTS.map(([id, label]) => (
                <ComponentRows
                  key={id}
                  id={id}
                  label={label}
                  component={data[id]}
                  note={id === "mesh" ? (outdated?.shown ?? unknownLibraries(data)) : null}
                  outdated={id === "mesh" && outdated !== null}
                  onReplace={() => {
                    replace.clearError();
                    setReplacing(true);
                  }}
                />
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}
      {replacing && data && (
        <ConfirmDialog
          title="Replace the mesh process?"
          consequence={
            `${outdated?.replacing ?? "The installed version is running already."} Connections over the mesh can drop.`
          }
          confirmLabel="Replace"
          safety="dangerous"
          loading={replace.loading}
          error={replace.error}
          onConfirm={() => void submitReplace()}
          onClose={() => setReplacing(false)}
        />
      )}
      <MetricsSection refreshKey={metricsRefresh} variant="subtitle1" sx={{ mt: 4 }}>
        <MetricGroup heading="Proxy">
          {PROXY_GRAPHS.map((g) => (
            <MetricGraph key={g.title} {...g} />
          ))}
        </MetricGroup>
        <MetricGroup heading="Resolver">
          {RESOLVER_GRAPHS.map((g) => (
            <MetricGraph key={g.title} {...g} />
          ))}
        </MetricGroup>
      </MetricsSection>
    </Box>
  );
}
