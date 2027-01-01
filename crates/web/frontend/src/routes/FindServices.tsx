import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Alert,
  Autocomplete,
  Box,
  Button,
  Checkbox,
  Chip,
  FormControlLabel,
  LinearProgress,
  MenuItem,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  TextField,
  Typography,
} from "@mui/material";
import { Fragment, useMemo, useState } from "react";
import { IconActionButton } from "../components/ActionButton";
import { More, mono, nameOf, NodeName, secondary, SubpageTitle } from "../components/mesh/nodes";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useOiQuery } from "../hooks/useOi";
import type { MeshFound, MeshFoundService, MeshNodeSummary, MeshProtocol } from "../lib/types";

/** The most nodes to name in a sentence. */
const NAMED = 3;

interface Narrowing {
  name: string | null;
  tags: string[];
  protocol: MeshProtocol | "";
}

/** Whether a service has all that is asked for, as the search itself has it. */
// spec: MSVC#searches
const has = ({ name, tags, protocol }: Narrowing) => (service: MeshFoundService) =>
  (name === null || service.name === name) &&
  (protocol === "" || service.protocol === protocol) &&
  tags.every((tag) => service.tags.includes(tag));

const sorted = (words: string[]) => [...new Set(words)].sort((a, b) => a.localeCompare(b));

const dormantOr = (node: MeshNodeSummary) => (node.dormant ? " (dormant)" : "");

/** The nodes that could offer services which are not in the list. */
// spec: UI#finding-services
function NotAsked({ nodes, unlisted }: { nodes: MeshNodeSummary[]; unlisted: number }) {
  const [open, setOpen] = useState(false);
  const count = nodes.length + unlisted;
  if (count <= NAMED) {
    return (
      <Alert severity="warning" sx={{ mb: 2 }}>
        {nodes.map((node, i) => (
          <Fragment key={node.node_id}>
            {i > 0 && (i === nodes.length - 1 ? " and " : ", ")}
            <strong title={node.mesh_name}>{nameOf(node)}</strong>
            {dormantOr(node)}
          </Fragment>
        ))}
        {" could not be asked."}
      </Alert>
    );
  }
  // Only the sentence is live, or opening the list would read out every node.
  return (
    <Alert
      severity="warning"
      role="presentation"
      sx={{ mb: 2, "& .MuiAlert-message": { flexGrow: 1 } }}
      action={
        <Button
          color="inherit"
          size="small"
          aria-expanded={open}
          aria-label={`${open ? "Hide" : "Show"} the nodes that could not be asked`}
          onClick={() => setOpen((was) => !was)}
        >
          {open ? "Hide" : "Show"}
        </Button>
      }
    >
      <span role="alert">
        <strong>{count.toLocaleString()} nodes</strong> could not be asked.
      </span>
      {open && (
        <Box
          component="ul"
          aria-label="Nodes that could not be asked"
          sx={{ m: 0, mt: 1, p: 0, listStyle: "none", columns: { sm: 2 }, columnGap: 3 }}
        >
          {nodes.map((node) => (
            <Box
              component="li"
              key={node.node_id}
              sx={{ py: 0.25, breakInside: "avoid", overflowWrap: "anywhere" }}
            >
              {node.description}
              {node.description !== null && dormantOr(node)}
              <Typography variant="caption" sx={{ ...mono, display: "block" }}>
                {node.mesh_name}
                {node.description === null && dormantOr(node)}
              </Typography>
            </Box>
          ))}
        </Box>
      )}
      {open && <More unlisted={unlisted} />}
    </Alert>
  );
}

function Row({ service }: { service: MeshFoundService }) {
  return (
    <TableRow>
      <TableCell sx={{ overflowWrap: "anywhere" }}>
        <NodeName node={service.node} />
      </TableCell>
      <TableCell sx={mono}>{service.name}</TableCell>
      <TableCell sx={mono}>
        {service.port}/{service.protocol}
      </TableCell>
      <TableCell>
        <Box sx={{ display: "flex", flexWrap: "wrap", gap: 0.5 }}>
          {service.tags.map((tag, i) => (
            <Chip key={i} label={tag} size="small" variant="outlined" />
          ))}
        </Box>
      </TableCell>
    </TableRow>
  );
}

/** Says no more than is known of the nodes that did not answer. */
// spec: UI#finding-services
function nothingFound({ not_asked, devices }: MeshFound): string {
  if (not_asked.length > 0) return "No services found on the nodes that answered.";
  return devices ? "No node offers such a service." : "No server offers such a service.";
}

// spec: UI#finding-services
export default function FindServices() {
  const [devices, setDevices] = useState(false);
  const [by, setBy] = useState<Narrowing>({ name: null, tags: [], protocol: "" });
  // Narrowed here and not by the search, which would wake every device again
  // for each change.
  const { data, loading, error, refetch } = useOiQuery<MeshFound>("/mesh/services/find", {
    devices,
  });
  const names = useMemo(
    () => sorted([...(data?.services ?? []).map(({ name }) => name), ...(by.name ? [by.name] : [])]),
    [data, by.name],
  );
  const tags = useMemo(
    () => sorted([...(data?.services ?? []).flatMap((service) => service.tags), ...by.tags]),
    [data, by.tags],
  );
  // Keyed by place in the whole answer: a peer may offer the same thing twice.
  const services = data?.services
    .map((service, at) => ({ service, at }))
    .filter(({ service }) => has(by)(service));
  const narrow = (more: Partial<Narrowing>) => setBy((prev) => ({ ...prev, ...more }));

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <SubpageTitle>Find services</SubpageTitle>
        <IconActionButton safety="read" tooltip="Refresh" onClick={refetch} disabled={loading}>
          <RefreshIcon />
        </IconActionButton>
      </Box>
      <Box
        sx={{
          display: "grid",
          gridTemplateColumns: {
            xs: "1fr",
            sm: "1fr 1fr",
            md: "minmax(0, 1fr) minmax(0, 1.4fr) minmax(0, 0.7fr) auto",
          },
          alignItems: "center",
          gap: 1,
        }}
      >
        <Autocomplete
          size="small"
          options={names}
          value={by.name}
          onChange={(_, name) => narrow({ name })}
          renderInput={(params) => (
            <TextField
              {...params}
              label="Name"
              placeholder="Any name"
              slotProps={{ ...params.slotProps, inputLabel: { shrink: true } }}
            />
          )}
        />
        <Autocomplete
          multiple
          size="small"
          options={tags}
          value={by.tags}
          onChange={(_, tags) => narrow({ tags })}
          renderInput={(params) => (
            <TextField
              {...params}
              label="Tags"
              placeholder={by.tags.length === 0 ? "Any tags" : undefined}
              slotProps={{ ...params.slotProps, inputLabel: { shrink: true } }}
            />
          )}
        />
        <TextField
          select
          size="small"
          label="Protocol"
          value={by.protocol}
          onChange={(e) => narrow({ protocol: e.target.value as Narrowing["protocol"] })}
          slotProps={{ inputLabel: { shrink: true }, select: { displayEmpty: true } }}
        >
          <MenuItem value="">Any</MenuItem>
          <MenuItem value="tcp">tcp</MenuItem>
          <MenuItem value="udp">udp</MenuItem>
        </TextField>
        <FormControlLabel
          label="Include devices"
          control={
            <Checkbox
              size="small"
              checked={devices}
              onChange={(e) => setDevices(e.target.checked)}
            />
          }
          slotProps={{ typography: { variant: "body2" } }}
          sx={{ m: 0, whiteSpace: "nowrap" }}
        />
      </Box>
      <LinearProgress
        aria-label="Searching"
        sx={{ my: 0.75, visibility: loading ? "visible" : "hidden" }}
      />
      {error ? (
        <OiErrorAlert error={error} />
      ) : (
        data && (
          <>
            {data.not_asked.length > 0 && (
              <NotAsked nodes={data.not_asked} unlisted={data.not_asked_unlisted} />
            )}
            {services?.length ? (
              <TableContainer component={Paper} variant="outlined">
                <Table size="small" aria-label="Services">
                  <TableHead>
                    <TableRow>
                      <TableCell>Node</TableCell>
                      <TableCell>Service</TableCell>
                      <TableCell>Port</TableCell>
                      <TableCell>Tags</TableCell>
                    </TableRow>
                  </TableHead>
                  <TableBody>
                    {services.map(({ service, at }) => (
                      <Row key={at} service={service} />
                    ))}
                  </TableBody>
                </Table>
              </TableContainer>
            ) : (
              <Typography sx={secondary}>{nothingFound(data)}</Typography>
            )}
          </>
        )
      )}
    </Box>
  );
}
