import StopIcon from "@mui/icons-material/Stop";
import {
  Box,
  Chip,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Typography,
} from "@mui/material";
import { Link } from "react-router-dom";
import { useOiAction } from "../hooks/useOiAction";
import { formatRelative } from "../lib/relative";
import type { Actor, ConnectedClients as Clients } from "../lib/types";
import { IconActionButton } from "./ActionButton";
import { OiErrorAlert } from "./OiErrorAlert";

function actorLabel(actor?: Actor): string {
  if (!actor) return "—";
  return actor.display ?? actor.id ?? actor.kind ?? "—";
}

// spec: UI#connected-clients
export function ConnectedClients({
  clients,
  onChanged,
}: {
  clients: Clients;
  onChanged: () => void;
}) {
  const { web, shells, forwards, actors } = clients;
  const { execute, error } = useOiAction();

  const handleStopShell = async (sessionId: string) => {
    await execute("/shells/stop", { session_id: sessionId });
    onChanged();
  };

  const handleStopForward = async (forwardId: string) => {
    await execute("/forwards/stop", { forward_id: forwardId });
    onChanged();
  };

  return (
    <>
      {error && <OiErrorAlert error={error} />}
      {/* spec: WEB#connected-clients */}
      {web.length > 0 && (
        <Box>
          <Typography variant="subtitle1" sx={{ mb: 1, fontWeight: 600 }}>
            Web sessions ({web.length})
          </Typography>
          <TableContainer component={Paper} variant="outlined">
            <Table size="small">
              <TableHead>
                <TableRow>
                  <TableCell>User</TableCell>
                  {/* spec: UI#guarded-controls */}
                  <TableCell>Mode</TableCell>
                  <TableCell>Connected</TableCell>
                  <TableCell>Last seen</TableCell>
                </TableRow>
              </TableHead>
              <TableBody>
                {web.map((s) => (
                  <TableRow key={s.id}>
                    <TableCell sx={{ color: "text.secondary" }}>
                      {s.actor_display ?? s.actor_id ?? s.actor_kind ?? "—"}
                    </TableCell>
                    <TableCell>
                      <Chip
                        label={s.safety_mode}
                        size="small"
                        variant={s.safety_mode === "read" ? "outlined" : "filled"}
                        color={
                          s.safety_mode === "dangerous"
                            ? "error"
                            : s.safety_mode === "write"
                              ? "warning"
                              : "default"
                        }
                        sx={{ fontFamily: "monospace" }}
                      />
                    </TableCell>
                    <TableCell sx={{ color: "text.secondary" }}>
                      {new Date(s.connected_at).toLocaleString()}
                    </TableCell>
                    <TableCell
                      sx={{ color: "text.secondary" }}
                      title={new Date(s.last_seen).toLocaleString()}
                    >
                      {formatRelative(s.last_seen)}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </TableContainer>
        </Box>
      )}

      {/* spec: WEB#connected-clients */}
      {actors.length > 0 && (
        <Box>
          <Typography variant="subtitle1" sx={{ mb: 1, fontWeight: 600 }}>
            Active operators ({actors.length})
          </Typography>
          <Typography
            variant="caption"
            sx={{ color: "text.secondary", display: "block", mb: 1 }}
          >
            Operators with attributed activity in the last 10 minutes.
            Includes web users and direct CLI users (seedling-ctl).
          </Typography>
          <TableContainer component={Paper} variant="outlined">
            <Table size="small">
              <TableHead>
                <TableRow>
                  <TableCell>User</TableCell>
                  <TableCell>Via</TableCell>
                  <TableCell>Last action</TableCell>
                  <TableCell>Last seen</TableCell>
                </TableRow>
              </TableHead>
              <TableBody>
                {actors.map((a) => (
                  <TableRow key={`${a.actor_kind}:${a.actor_id}`}>
                    <TableCell sx={{ fontFamily: "monospace" }}>
                      {a.actor_display ?? a.actor_id}
                    </TableCell>
                    <TableCell>
                      <Chip label={a.actor_kind} size="small" variant="outlined" />
                    </TableCell>
                    <TableCell sx={{ color: "text.secondary" }}>
                      {a.last_action}
                    </TableCell>
                    <TableCell
                      sx={{ color: "text.secondary" }}
                      title={new Date(a.last_seen).toLocaleString()}
                    >
                      {formatRelative(a.last_seen)}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </TableContainer>
        </Box>
      )}

      {shells.length > 0 && (
        <Box>
          <Typography variant="subtitle1" sx={{ mb: 1, fontWeight: 600 }}>
            Shells ({shells.length})
          </Typography>
          <TableContainer component={Paper} variant="outlined">
            <Table size="small">
              <TableHead>
                <TableRow>
                  <TableCell>App</TableCell>
                  <TableCell>Shell</TableCell>
                  <TableCell>Actor</TableCell>
                  <TableCell>Opened</TableCell>
                  <TableCell width={40} />
                </TableRow>
              </TableHead>
              <TableBody>
                {shells.map((s) => (
                  <TableRow key={s.session_id}>
                    <TableCell sx={{ fontFamily: "monospace" }}>
                      {s.app === "_volumes"
                        ? <Typography variant="caption" sx={{
                        color: "text.secondary"
                      }}>volumes</Typography>
                        : <Link to={`/apps/${s.app}`}>{s.app}</Link>}
                    </TableCell>
                    <TableCell sx={{ fontFamily: "monospace" }}>{s.name}</TableCell>
                    <TableCell sx={{ color: "text.secondary" }}>{actorLabel(s.actor)}</TableCell>
                    <TableCell sx={{ color: "text.secondary" }}>
                      {new Date(s.opened_at).toLocaleString()}
                    </TableCell>
                    <TableCell align="right" sx={{ px: 0.5 }}>
                      <IconActionButton
                        safety="dangerous"
                        tooltip="Stop shell"
                        onClick={() => void handleStopShell(s.session_id)}
                      >
                        <StopIcon sx={{ fontSize: 16 }} />
                      </IconActionButton>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </TableContainer>
        </Box>
      )}

      {forwards.length > 0 && (
        <Box>
          <Typography variant="subtitle1" sx={{ mb: 1, fontWeight: 600 }}>
            Port forwards ({forwards.length})
          </Typography>
          <TableContainer component={Paper} variant="outlined">
            <Table size="small">
              <TableHead>
                <TableRow>
                  <TableCell>App</TableCell>
                  <TableCell>Service</TableCell>
                  <TableCell>Port</TableCell>
                  <TableCell>Proto</TableCell>
                  <TableCell>Actor</TableCell>
                  <TableCell>Opened</TableCell>
                  <TableCell width={40} />
                </TableRow>
              </TableHead>
              <TableBody>
                {forwards.map((f) => (
                  <TableRow key={f.forward_id}>
                    <TableCell sx={{ fontFamily: "monospace" }}>
                      <Link to={`/apps/${f.app}`}>{f.app}</Link>
                    </TableCell>
                    <TableCell sx={{ fontFamily: "monospace" }}>{f.service}</TableCell>
                    <TableCell sx={{ fontFamily: "monospace" }}>{f.port}</TableCell>
                    <TableCell>
                      <Chip label={f.proto} size="small" variant="outlined" />
                    </TableCell>
                    <TableCell sx={{ color: "text.secondary" }}>{actorLabel(f.actor)}</TableCell>
                    <TableCell sx={{ color: "text.secondary" }}>
                      {new Date(f.opened_at).toLocaleString()}
                    </TableCell>
                    <TableCell align="right" sx={{ px: 0.5 }}>
                      <IconActionButton
                        safety="dangerous"
                        tooltip="Stop forward"
                        onClick={() => void handleStopForward(f.forward_id)}
                      >
                        <StopIcon sx={{ fontSize: 16 }} />
                      </IconActionButton>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </TableContainer>
        </Box>
      )}
    </>
  );
}
