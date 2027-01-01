import {
  Alert,
  Box,
  FormControlLabel,
  MenuItem,
  Radio,
  RadioGroup,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../hooks/useOiAction";
import { useOiQuery } from "../hooks/useOi";
import { looksLikeRemoteHost } from "../lib/services";
import type {
  MeshNode,
  MeshNodes,
  MeshOffered,
  MeshOfferedService,
  MeshProtocol,
  SiteService,
  SiteServiceEndpoint,
  SiteServiceProtocol,
} from "../lib/types";
import { ActionDialog } from "./ActionDialog";
import { isDevice, More, mono, nameOf, secondary } from "./mesh/nodes";
import { OiErrorAlert } from "./OiErrorAlert";

const PROTOCOLS: SiteServiceProtocol[] = ["tcp", "udp", "http"];
const MESH_PROTOCOLS: MeshProtocol[] = ["tcp", "udp"];

const wide = {
  display: "grid",
  gridTemplateColumns: { xs: "1fr", sm: "minmax(0, 1fr) 150px" },
  gap: 2,
};

function portOf(text: string): number | null {
  const port = Number(text);
  return Number.isInteger(port) && port >= 1 && port <= 65535 ? port : null;
}

function PortField({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <TextField
      label={label}
      size="small"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      slotProps={{ htmlInput: { inputMode: "numeric", style: mono } }}
    />
  );
}

function ProtocolField<P extends SiteServiceProtocol>({
  protocols,
  value,
  onChange,
}: {
  protocols: P[];
  value: P;
  onChange: (value: P) => void;
}) {
  return (
    <TextField
      select
      label="Protocol"
      size="small"
      value={value}
      onChange={(e) => onChange(e.target.value as P)}
    >
      {protocols.map((protocol) => (
        <MenuItem key={protocol} value={protocol}>
          {protocol}
        </MenuItem>
      ))}
    </TextField>
  );
}

/** Adds an endpoint to a site service, at an address or at another node of the
 *  mesh. */
export function AddEndpointDialog({
  service,
  onClose,
  onSuccess,
}: {
  service: SiteService;
  onClose: () => void;
  onSuccess: () => void;
}) {
  const { execute, loading, error, clearError } = useOiAction();
  const [kind, setKind] = useState<"address" | "node">("address");
  const [servicePort, setServicePort] = useState("");
  const [protocol, setProtocol] = useState<SiteServiceProtocol>("tcp");
  const [remoteHost, setRemoteHost] = useState("");
  const [remotePort, setRemotePort] = useState("");
  const [link, setLink] = useState<SiteServiceEndpoint | null>(null);
  const [validationError, setValidationError] = useState<string | null>(null);

  const typed = (): SiteServiceEndpoint | null => {
    const service_port = portOf(servicePort);
    const remote_port = portOf(remotePort);
    if (service_port === null) setValidationError("service port must be 1–65535");
    else if (remote_port === null) setValidationError("remote port must be 1–65535");
    else if (!looksLikeRemoteHost(remoteHost)) {
      setValidationError("remote host must be an IP literal (IPv6/IPv4) or a valid DNS name");
    } else return { service_port, protocol, remote_host: remoteHost, remote_port };
    return null;
  };

  const submit = async () => {
    setValidationError(null);
    const endpoint = kind === "node" ? link : typed();
    if (!endpoint) return;
    const params = { name: service.name, ...endpoint };
    if ((await execute("/services/site/endpoint/add", params)) === null) return;
    onSuccess();
    onClose();
  };

  return (
    <ActionDialog
      title={
        <>
          Add endpoint to{" "}
          <Box component="span" sx={mono}>
            {service.name}
          </Box>
        </>
      }
      submitLabel="Add endpoint"
      safety="write"
      canSubmit={kind === "node" ? link !== null : !!servicePort && !!remoteHost && !!remotePort}
      loading={loading}
      error={error}
      onSubmit={() => void submit()}
      onClose={onClose}
    >
      <RadioGroup
        row
        aria-label="Goes to"
        value={kind}
        onChange={(e) => {
          clearError();
          setValidationError(null);
          setLink(null);
          setKind(e.target.value as typeof kind);
        }}
      >
        {(["address", "node"] as const).map((value) => (
          <FormControlLabel
            key={value}
            value={value}
            control={<Radio size="small" />}
            slotProps={{ typography: { variant: "body2" } }}
            label={value === "address" ? "Address" : "Mesh node"}
          />
        ))}
      </RadioGroup>
      {validationError && <Alert severity="error">{validationError}</Alert>}
      {kind === "node" ? (
        <LinkFields onChange={setLink} />
      ) : (
        <>
          <Box sx={wide}>
            <PortField label="Service port" value={servicePort} onChange={setServicePort} />
            <ProtocolField protocols={PROTOCOLS} value={protocol} onChange={setProtocol} />
          </Box>
          <Box sx={wide}>
            <TextField
              label="Remote host"
              size="small"
              value={remoteHost}
              onChange={(e) => setRemoteHost(e.target.value)}
              placeholder="2001:db8::1, 10.0.0.1, or db.example.com"
              slotProps={{ htmlInput: { style: mono } }}
            />
            <PortField label="Remote port" value={remotePort} onChange={setRemotePort} />
          </Box>
          <Typography variant="caption" sx={secondary}>
            Service port and remote port may differ. IPv4 and A-only DNS backends route via NAT64;
            status is shown in the resolver cache.
          </Typography>
        </>
      )}
    </ActionDialog>
  );
}

// spec: UI#links-to-a-peers-service
function LinkFields({ onChange }: { onChange: (link: SiteServiceEndpoint | null) => void }) {
  const { data, loading, error } = useOiQuery<MeshNodes>("/mesh/nodes/list", {});
  const [chosen, setChosen] = useState("");
  const hosts = (data?.nodes ?? []).filter((node) => !isDevice(node) && !node.unread);
  const node = hosts.find(({ node_id }) => node_id === chosen);
  if (error) return <OiErrorAlert error={error} />;
  if (!loading && hosts.length === 0) {
    return (
      <Typography variant="body2" sx={secondary}>
        No other server to use yet.
      </Typography>
    );
  }
  return (
    <>
      <TextField
        select
        label="Node"
        size="small"
        value={chosen}
        onChange={(e) => {
          onChange(null);
          setChosen(e.target.value);
        }}
      >
        {hosts.map(({ node_id, mesh_name, description }) => (
          <MenuItem key={node_id} value={node_id} sx={{ whiteSpace: "normal" }}>
            <Box component="span" sx={{ minWidth: 0, overflowWrap: "anywhere" }}>
              {description !== null && `${description} `}
              <Typography
                component="span"
                variant={description === null ? "inherit" : "caption"}
                sx={{ ...mono, ...(description !== null && secondary) }}
              >
                {mesh_name}
              </Typography>
            </Box>
          </MenuItem>
        ))}
      </TextField>
      {node && <PeerService key={node.node_id} node={node} onChange={onChange} />}
    </>
  );
}

const serviceKey = ({ port, protocol }: MeshOfferedService) => `${port}/${protocol}`;

/** Which service of a node to link to: one it offers, or its port where the
 *  node cannot be asked. */
// spec: UI#links-to-a-peers-service
function PeerService({
  node,
  onChange,
}: {
  node: MeshNode;
  onChange: (link: SiteServiceEndpoint | null) => void;
}) {
  const { data, loading, error } = useOiQuery<MeshOffered>("/mesh/services/offered", {
    node: node.node_id,
  });
  const [remotePort, setRemotePort] = useState("");
  const [protocol, setProtocol] = useState<MeshProtocol>("tcp");
  // What is typed, or the remote port until something is.
  const [typedPort, setTypedPort] = useState<string | null>(null);

  const set = (next: { remote?: string; protocol?: MeshProtocol; service?: string }) => {
    const remote = next.remote ?? remotePort;
    const over = next.protocol ?? protocol;
    const typed = next.service ?? typedPort;
    setRemotePort(remote);
    setProtocol(over);
    setTypedPort(typed);
    const remote_port = portOf(remote);
    const service_port = portOf(typed ?? remote);
    onChange(
      remote_port !== null && service_port !== null
        ? { service_port, protocol: over, remote_host: node.mesh_name, remote_port }
        : null,
    );
  };
  const servicePort = (
    <PortField
      label="Service port"
      value={typedPort ?? remotePort}
      onChange={(service) => set({ service })}
    />
  );

  if (error) {
    return (
      <>
        <Alert severity="warning">
          {nameOf(node)} did not answer. Give the port of its service.
          <Typography variant="caption" sx={{ display: "block", overflowWrap: "anywhere" }}>
            {error.message}
          </Typography>
        </Alert>
        <Box sx={{ ...wide, gridTemplateColumns: { xs: "1fr", sm: "repeat(3, minmax(0, 1fr))" } }}>
          <PortField
            label="Remote port"
            value={remotePort}
            onChange={(remote) => set({ remote })}
          />
          <ProtocolField
            protocols={MESH_PROTOCOLS}
            value={protocol}
            onChange={(next) => set({ protocol: next })}
          />
          {servicePort}
        </Box>
      </>
    );
  }
  if (data?.services.length === 0) {
    return (
      <Typography variant="body2" sx={secondary}>
        {nameOf(node)} offers this server no services.
      </Typography>
    );
  }
  return (
    <Box sx={wide}>
      <TextField
        select
        label="Service"
        size="small"
        disabled={loading}
        helperText={loading ? "Asking the node…" : undefined}
        value={data && remotePort ? `${remotePort}/${protocol}` : ""}
        onChange={(e) => {
          const offered = data?.services.find((service) => serviceKey(service) === e.target.value);
          if (offered) set({ remote: String(offered.port), protocol: offered.protocol });
        }}
        slotProps={{ select: { sx: mono } }}
      >
        {(data?.services ?? []).map((offered) => (
          <MenuItem key={serviceKey(offered)} value={serviceKey(offered)} sx={mono}>
            <span>
              {offered.name} {serviceKey(offered)}
              {offered.tags.length > 0 && (
                <Typography component="span" variant="caption" sx={{ ...secondary, ml: 1 }}>
                  {offered.tags.join(", ")}
                </Typography>
              )}
            </span>
          </MenuItem>
        ))}
      </TextField>
      {servicePort}
      {data && <More unlisted={data.unlisted} />}
    </Box>
  );
}
