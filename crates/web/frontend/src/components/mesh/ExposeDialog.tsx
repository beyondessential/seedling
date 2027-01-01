import {
  Box,
  Checkbox,
  FormControlLabel,
  MenuItem,
  Radio,
  RadioGroup,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import { useOiQuery } from "../../hooks/useOi";
import { nameError } from "../../lib/names";
import { nameServiceTarget } from "../../lib/services";
import type {
  AppServicePort,
  ExportedService,
  MeshAccess,
  MeshExposedService,
  MeshNode,
  MeshNodes,
  MeshNodeSummary,
  ServiceRef,
  SiteService,
} from "../../lib/types";
import { ActionDialog } from "../ActionDialog";
import { ConfirmDialog } from "../ConfirmDialog";
import { OiErrorAlert } from "../OiErrorAlert";
import { isDevice, listOf, More, mono, secondary } from "./nodes";

/** What becomes of the connections of who loses a service, said beforehand. */
export const CLOSES_AT_ONCE = "Open connections close at once.";

/** Something a service can be exposed from, and the ports it has. */
interface Choice {
  target: ServiceRef;
  ports: AppServicePort[];
}

const samePort = (a: AppServicePort, b: AppServicePort) =>
  a.port === b.port && a.protocol === b.protocol;
const portName = ({ port, protocol }: AppServicePort) => `${port}/${protocol}`;

/** The targets the host has, and the one in use where it is not among them. */
// spec: MSVC#exposed-services
function choices(
  sites: SiteService[],
  exported: ExportedService[],
  now: MeshExposedService | null,
): Choice[] {
  const all: Choice[] = [
    ...exported.map(({ app, service_name, ports }) => ({
      target: { kind: "app" as const, app, service: service_name },
      ports,
    })),
    ...sites
      .filter((site) => site.endpoints.every((endpoint) => endpoint.node_id === undefined))
      .map(({ name, endpoints }) => ({
        target: { kind: "site" as const, name },
        ports: endpoints
          .map(({ service_port, protocol }): AppServicePort => ({
            port: service_port,
            protocol: protocol === "udp" ? "udp" : "tcp",
          }))
          .filter((port, i, ports) => ports.findIndex((other) => samePort(other, port)) === i),
      })),
  ];
  if (now) {
    const inUse = { port: now.target_port, protocol: now.protocol };
    const key = targetKey(now.target);
    const at = all.findIndex(({ target }) => targetKey(target) === key);
    const ports = at === -1 ? [] : all[at].ports;
    if (!ports.some((port) => samePort(port, inUse))) {
      const kept = { target: now.target, ports: [...ports, inUse] };
      if (at === -1) all.push(kept);
      else all[at] = kept;
    }
  }
  return all
    .map(({ target, ports }) => ({
      target,
      // A service keeps the protocol it was exposed with.
      ports: ports.filter(({ protocol }) => !now || protocol === now.protocol),
    }))
    .filter(({ ports }) => ports.length > 0);
}

const targetKey = (target: ServiceRef) => `${target.kind}:${nameServiceTarget(target)}`;

/** Who a change takes a service away from, as a sentence names them. */
// spec: UI#mesh
export function takenFrom(
  now: Pick<MeshExposedService, "access" | "nodes">,
  access: MeshAccess,
  chosen: ReadonlySet<string>,
): string | null {
  if (access === "all") return null;
  if (now.access !== "nodes") {
    if (access === "hosts") return now.access === "all" ? "phones and laptops" : null;
    const every = now.access === "all" ? "every node" : "every server";
    return chosen.size > 0 ? `${every} but those chosen` : every;
  }
  const lost = now.nodes.filter((node) =>
    access === "hosts" ? node.node_type === null || isDevice(node) : !chosen.has(node.node_id),
  );
  return lost.length > 0 ? listOf(lost) : null;
}

/** The nodes to choose from, those listed that are trusted no longer among
 *  them. */
function pickable(listed: MeshNode[], now: MeshExposedService | null): MeshNodeSummary[] {
  const nodes = listed.filter((node) => !node.unread);
  const known = new Set(nodes.map((node) => node.node_id));
  const gone = (now?.nodes ?? []).filter((node) => !known.has(node.node_id));
  return [...nodes.filter((n) => !isDevice(n)), ...nodes.filter(isDevice), ...gone];
}

const check = {
  mr: 0,
  minWidth: 0,
  "& .MuiRadio-root, & .MuiCheckbox-root": { py: 0.5 },
  "& .MuiFormControlLabel-label": { flexGrow: 1, minWidth: 0 },
};
const body2 = { typography: { variant: "body2" } } as const;

function NodeChoice({
  nodes,
  unlisted,
  chosen,
  onChoose,
}: {
  nodes: MeshNodeSummary[];
  unlisted: number;
  chosen: ReadonlySet<string>;
  onChoose: (chosen: ReadonlySet<string>) => void;
}) {
  return (
    <Box
      sx={{
        ml: "26px",
        mb: 0.5,
        px: 1.5,
        py: 0.5,
        border: 1,
        borderColor: "divider",
        borderRadius: 1,
        maxHeight: 260,
        overflowY: "auto",
        display: "flex",
        flexDirection: "column",
      }}
    >
      {nodes.map((node) => (
        <FormControlLabel
          key={node.node_id}
          sx={check}
          control={
            <Checkbox
              size="small"
              checked={chosen.has(node.node_id)}
              onChange={(e) => {
                const next = new Set(chosen);
                if (e.target.checked) next.add(node.node_id);
                else next.delete(node.node_id);
                onChoose(next);
              }}
            />
          }
          slotProps={body2}
          label={
            <Box
              component="span"
              sx={{ display: "flex", flexWrap: "wrap", columnGap: 1, alignItems: "baseline" }}
            >
              {node.description !== null && (
                <Box component="span" sx={{ flexGrow: 1, overflowWrap: "anywhere" }}>
                  {node.description}
                </Box>
              )}
              <Typography component="span" variant="caption" sx={{ ...mono, ...secondary }}>
                {node.mesh_name}
              </Typography>
            </Box>
          }
        />
      ))}
      <More unlisted={unlisted} />
    </Box>
  );
}

/** Exposes a service, or changes one that is. */
// spec: UI#mesh
export function ExposeDialog({
  now,
  nodes,
  onSaved,
  onClose,
}: {
  /** The service to change, `null` to expose another. */
  now: MeshExposedService | null;
  nodes: MeshNodes;
  onSaved: () => void;
  onClose: () => void;
}) {
  const sites = useOiQuery<SiteService[]>("/services/site/list", {});
  const exported = useOiQuery<ExportedService[]>("/services/exported/list", {});
  const { execute, loading, error, clearError } = useOiAction();
  const [target, setTarget] = useState(now ? targetKey(now.target) : "");
  const [targetPort, setTargetPort] = useState(
    now ? portName({ port: now.target_port, protocol: now.protocol }) : "",
  );
  const [name, setName] = useState(now?.name ?? "");
  // What is typed, or the target's port until something is.
  const [typedPort, setTypedPort] = useState<string | null>(now ? String(now.port) : null);
  const [tags, setTags] = useState((now?.tags ?? []).join(" "));
  const [access, setAccess] = useState<MeshAccess>(now?.access ?? "nodes");
  const [chosen, setChosen] = useState<ReadonlySet<string>>(
    () => new Set(now?.nodes.map((node) => node.node_id)),
  );
  const [compress, setCompress] = useState(now?.compression ?? true);
  const [confirming, setConfirming] = useState(false);

  const targets = choices(sites.data ?? [], exported.data ?? [], now);
  const of = targets.find((choice) => targetKey(choice.target) === target);
  const at = of?.ports.find((choice) => portName(choice) === targetPort);
  const port = typedPort ?? String(at?.port ?? "");
  const wrongName = now ? null : nameError(name);
  const complete = of && at && name !== "" && wrongName === null && /^[1-9]\d*$/.test(port);
  const lost = now && takenFrom(now, access, chosen);
  const pickFrom = pickable(nodes.nodes, now);

  const save = async () => {
    if (!of || !at) return;
    const settings = {
      name,
      target: of.target,
      target_port: at.port,
      tags: tags.split(/[\s,]+/).filter(Boolean),
      access,
      nodes: access === "nodes" ? [...chosen] : [],
      ...(at.protocol === "tcp" && { compression: compress }),
    };
    const done = now
      ? await execute("/mesh/services/change", settings)
      : await execute("/mesh/services/expose", {
          ...settings,
          port: Number(port),
          protocol: at.protocol,
        });
    if (done !== null) onSaved();
  };

  if (confirming && lost) {
    return (
      <ConfirmDialog
        title={`Take ${name} away from ${lost}?`}
        consequence={CLOSES_AT_ONCE}
        confirmLabel="Take away"
        safety="dangerous"
        loading={loading}
        error={error}
        onConfirm={() => void save()}
        onClose={() => {
          clearError();
          setConfirming(false);
        }}
      />
    );
  }

  const row = {
    display: "grid",
    gridTemplateColumns: { xs: "1fr", sm: "minmax(0, 1fr) 150px" },
    gap: 2,
  };
  return (
    <ActionDialog
      title={now ? `Change ${now.name}` : "Expose a service"}
      submitLabel={now ? "Save" : "Expose"}
      safety={lost ? "dangerous" : "write"}
      canSubmit={!!complete}
      loading={loading}
      error={error}
      onSubmit={() => (lost ? setConfirming(true) : void save())}
      onClose={onClose}
    >
      {[sites.error, exported.error].map(
        (failed) => failed && <OiErrorAlert key={failed.method} error={failed} />,
      )}
      <Box sx={row}>
        <TextField
          select
          label="Target"
          size="small"
          value={of ? target : ""}
          onChange={(e) => {
            const next = targets.find((choice) => targetKey(choice.target) === e.target.value);
            setTarget(e.target.value);
            setTargetPort(next?.ports.length === 1 ? portName(next.ports[0]) : "");
          }}
          slotProps={{ select: { sx: mono } }}
        >
          {targets.length === 0 && !sites.loading && !exported.loading && (
            <MenuItem disabled value="">
              No services to expose
            </MenuItem>
          )}
          {targets.map((choice) => (
            <MenuItem key={targetKey(choice.target)} value={targetKey(choice.target)} sx={mono}>
              {nameServiceTarget(choice.target)}
            </MenuItem>
          ))}
        </TextField>
        <TextField
          select
          label="Target port"
          size="small"
          disabled={!of}
          value={at ? targetPort : ""}
          onChange={(e) => setTargetPort(e.target.value)}
          slotProps={{ select: { sx: mono } }}
        >
          {(of?.ports ?? []).map((choice) => (
            <MenuItem key={portName(choice)} value={portName(choice)} sx={mono}>
              {portName(choice)}
            </MenuItem>
          ))}
        </TextField>
      </Box>
      {!now && (
        <Box sx={row}>
          <TextField
            label="Name"
            size="small"
            value={name}
            onChange={(e) => setName(e.target.value)}
            error={wrongName !== null}
            helperText={wrongName}
            slotProps={{ htmlInput: { style: mono } }}
          />
          <TextField
            label="Port"
            size="small"
            value={port}
            onChange={(e) => setTypedPort(e.target.value)}
            slotProps={{ htmlInput: { style: mono, inputMode: "numeric" } }}
          />
        </Box>
      )}
      <TextField
        label="Tags"
        size="small"
        placeholder="Optional"
        value={tags}
        onChange={(e) => setTags(e.target.value)}
        slotProps={{ inputLabel: { shrink: true } }}
      />
      <Box component="fieldset" sx={{ border: 0, p: 0, m: 0, minWidth: 0 }}>
        <Typography component="legend" variant="caption" sx={{ ...secondary, p: 0 }}>
          Who can use it
        </Typography>
        <RadioGroup value={access} onChange={(e) => setAccess(e.target.value as MeshAccess)}>
          <FormControlLabel
            value="nodes"
            sx={check}
            control={<Radio size="small" />}
            slotProps={body2}
            label="These nodes"
          />
          {access === "nodes" && pickFrom.length > 0 && (
            <NodeChoice
              nodes={pickFrom}
              unlisted={nodes.unlisted}
              chosen={chosen}
              onChoose={setChosen}
            />
          )}
          <FormControlLabel
            value="hosts"
            sx={check}
            control={<Radio size="small" />}
            slotProps={body2}
            label="Every server"
          />
          <FormControlLabel
            value="all"
            sx={check}
            control={<Radio size="small" />}
            slotProps={body2}
            label="Every node, phones and laptops included"
          />
        </RadioGroup>
      </Box>
      {at?.protocol !== "udp" && (
        <FormControlLabel
          sx={check}
          control={
            <Checkbox
              size="small"
              checked={compress}
              onChange={(e) => setCompress(e.target.checked)}
            />
          }
          slotProps={body2}
          label="Compress traffic"
        />
      )}
    </ActionDialog>
  );
}
