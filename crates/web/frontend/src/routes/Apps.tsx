import AddIcon from "@mui/icons-material/Add";
import CancelIcon from "@mui/icons-material/Cancel";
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
import { useCallback } from "react";
import { Link, useNavigate } from "react-router-dom";
import {
  IconActionButton,
  SolidActionButton,
} from "../components/ActionButton";
import { Markdown } from "../components/Markdown";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useOiAction } from "../hooks/useOiAction";
import { useOiQuery } from "../hooks/useOi";
import { useEventRefresh } from "../hooks/useEventRefresh";
import { appPriorityColor, statusColor, statusLabel } from "../lib/status";
import type { AppSummary, SeedlingEvent } from "../lib/types";

const APP_LIST_EVENTS: Set<string> = new Set([
  "AppRegistered", "AppDeregistered", "AppUpdated", "AppPhaseChanged",
  "OperationStarted", "OperationCompleted", "OperationFailed", "OperationCancelled",
  "FaultFiled", "FaultCleared", "ResourceStopped", "ResourceUnstopped",
  "AppPriorityChanged", "AppSeedRotated",
]);

export default function Apps() {
  const { data: apps, loading: appsLoading, error: appsError, refetch: refetchApps } =
    useOiQuery<AppSummary[]>("/apps/list", {});
  const { execute: cancelOp, loading: cancelling } = useOiAction();

  const matchApps = useCallback((ev: SeedlingEvent) => APP_LIST_EVENTS.has(ev.type), []);
  useEventRefresh(refetchApps, matchApps);

  const navigate = useNavigate();

  const handleCancelOp = async (appName: string) => {
    try {
      await cancelOp("/apps/action/cancel", { app: appName });
      refetchApps();
    } catch {
      // surfaced by useOiAction globally
    }
  };

  return (
    <Box sx={{ p: 3, maxWidth: 900, mx: "auto" }}>
      {/* Apps */}
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>Apps</Typography>
        <SolidActionButton
          safety="write"
          size="small"
          startIcon={<AddIcon />}
          onClick={() => navigate("/apps/new")}
        >
          New app
        </SolidActionButton>
        <IconActionButton
          safety="read"
          tooltip="Refresh"
          onClick={refetchApps}
          disabled={appsLoading}
        >
          <RefreshIcon />
        </IconActionButton>
      </Box>
      {appsError && <OiErrorAlert error={appsError} />}
      {appsLoading && !apps && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {apps && (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>Name</TableCell>
                <TableCell>Status</TableCell>
              </TableRow>
            </TableHead>
            <TableBody>
              {apps.length === 0 && (
                <TableRow>
                  <TableCell colSpan={2} align="center" sx={{ color: "text.secondary", py: 4 }}>
                    No apps registered.
                  </TableCell>
                </TableRow>
              )}
              {apps.map((app) => (
                <TableRow
                  key={app.name}
                  hover
                  onClick={() => void navigate(`/apps/${app.name}`)}
                  sx={{ cursor: "pointer" }}
                >
                  <TableCell sx={{ fontWeight: 500 }}>
                    {app.name}
                    {app.description && (
                      <Typography
                        variant="caption"
                        component="div"
                        sx={{
                          color: "text.secondary",
                          fontWeight: 400,
                          mt: 0.25,
                        }}
                      >
                        <Markdown text={app.description.split(/\n\s*\n/, 1)[0]} inline />
                      </Typography>
                    )}
                    {/* spec: UI#app-status */}
                    {(app.canopy_applications ?? []).length > 0 && (
                      <Box sx={{ display: "flex", gap: 0.5, mt: 0.5, flexWrap: "wrap" }}>
                        {(app.canopy_applications ?? []).map((a) => (
                          <Chip
                            key={a.type}
                            label={a.type}
                            size="small"
                            color={statusColor(a.status)}
                            variant="outlined"
                            component={Link}
                            to={`/apps/${app.name}?application=${encodeURIComponent(a.type)}`}
                            clickable
                            onClick={(e: React.MouseEvent) => e.stopPropagation()}
                          />
                        ))}
                      </Box>
                    )}
                  </TableCell>
                  <TableCell>
                    <Box sx={{ display: "flex", gap: 0.5, alignItems: "center" }}>
                      <Chip
                        label={statusLabel(app.status, app.action_name, app.gate)}
                        color={statusColor(app.status)}
                        size="small"
                      />
                      {/* spec: UI#app-status */}
                      {app.fault_count !== undefined && app.fault_count > 0 && (
                        <Chip
                          label={`${app.fault_count} fault${app.fault_count === 1 ? "" : "s"}`}
                          size="small"
                          color="error"
                          variant="outlined"
                        />
                      )}
                      {/* spec: UI#priority */}
                      {/* Only a deliberately changed standing draws the eye;
                          an app at normal shows nothing. */}
                      {app.priority !== undefined && app.priority !== "normal" && (
                        <Chip
                          label={`${app.priority} priority`}
                          size="small"
                          color={appPriorityColor(app.priority)}
                          variant="outlined"
                        />
                      )}
                      {app.has_stopped_resources && (
                        <Chip label="partially running" size="small" color="warning" variant="outlined" />
                      )}
                      {app.status === "operating" && (
                        <IconActionButton
                          safety="dangerous"
                          tooltip="Cancel operation"
                          disabled={cancelling}
                          onClick={(e) => {
                            e.stopPropagation();
                            void handleCancelOp(app.name);
                          }}
                        >
                          <CancelIcon sx={{ fontSize: 16 }} />
                        </IconActionButton>
                      )}
                    </Box>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}
    </Box>
  );
}
