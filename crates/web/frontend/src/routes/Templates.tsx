import AddIcon from "@mui/icons-material/Add";
import DeleteIcon from "@mui/icons-material/Delete";
import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Box,
  Button,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Typography,
} from "@mui/material";
import { useCallback, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import {
  IconActionButton,
  SolidActionButton,
} from "../components/ActionButton";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useEventRefresh } from "../hooks/useEventRefresh";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import type { SeedlingEvent, TemplateSummary } from "../lib/types";


const TEMPLATE_EVENTS: Set<string> = new Set([
  "TemplateCreated",
  "TemplateUpdated",
  "TemplateRemoved",
  "TemplateInstantiated",
]);

export default function Templates() {
  const navigate = useNavigate();
  const {
    data: templates,
    loading,
    error,
    refetch,
  } = useOiQuery<TemplateSummary[]>("/templates/list", {});
  const { execute: removeExec, error: removeError } = useOiAction();

  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);

  const matchTemplateEvents = useCallback(
    (ev: SeedlingEvent) => TEMPLATE_EVENTS.has(ev.type),
    [],
  );
  useEventRefresh(refetch, matchTemplateEvents);

  const handleRemove = async (target: string) => {
    if ((await removeExec("/templates/remove", { name: target })) === null) return;
    setConfirmRemove(null);
    refetch();
  };

  return (
    <Box sx={{ p: 3, maxWidth: 900, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography
          component={Link}
          to="/"
          variant="body2"
          sx={{
            color: "text.secondary",
            textDecoration: "none",
            "&:hover": { textDecoration: "underline" },
          }}
        >
          Apps
        </Typography>
        <Typography variant="body2" sx={{
          color: "text.disabled"
        }}>
          /
        </Typography>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Templates
        </Typography>
        <SolidActionButton
          safety="write"
          size="small"
          startIcon={<AddIcon />}
          onClick={() => navigate("/templates/new")}
        >
          New template
        </SolidActionButton>
        <IconActionButton
          safety="read"
          tooltip="Refresh"
          onClick={refetch}
          disabled={loading}
        >
          <RefreshIcon />
        </IconActionButton>
      </Box>
      {error && <OiErrorAlert error={error} />}
      {removeError && <OiErrorAlert error={removeError} />}
      {loading && !templates && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {templates && (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>Name</TableCell>
                <TableCell>Description</TableCell>
                <TableCell>Created</TableCell>
                <TableCell width={40} />
              </TableRow>
            </TableHead>
            <TableBody>
              {templates.length === 0 && (
                <TableRow>
                  <TableCell
                    colSpan={4}
                    align="center"
                    sx={{ color: "text.secondary", py: 4 }}
                  >
                    No templates uploaded.
                  </TableCell>
                </TableRow>
              )}
              {templates.map((t) => (
                <TableRow
                  key={t.name}
                  hover
                  onClick={() => void navigate(`/templates/${t.name}`)}
                  sx={{ cursor: "pointer" }}
                >
                  <TableCell sx={{ fontFamily: "monospace", fontWeight: 500 }}>
                    {t.name}
                  </TableCell>
                  <TableCell sx={{ color: "text.secondary" }}>
                    {t.description ?? "—"}
                  </TableCell>
                  <TableCell sx={{ color: "text.secondary" }}>
                    {new Date(t.created_at).toLocaleString()}
                  </TableCell>
                  <TableCell align="right" sx={{ px: 0.5 }}>
                    <IconActionButton
                      safety="dangerous"
                      tooltip="Remove template"
                      onClick={(e) => {
                        e.stopPropagation();
                        setConfirmRemove(t.name);
                      }}
                    >
                      <DeleteIcon sx={{ fontSize: 16 }} />
                    </IconActionButton>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}
      <Dialog
        open={confirmRemove !== null}
        onClose={() => setConfirmRemove(null)}
      >
        <DialogTitle>Remove template?</DialogTitle>
        <DialogContent>
          <Typography>
            Remove template{" "}
            <Box
              component="span"
              sx={{ fontFamily: "monospace", fontWeight: 500 }}
            >
              {confirmRemove}
            </Box>
            ? Apps already instantiated from it are unaffected.
          </Typography>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setConfirmRemove(null)}>Cancel</Button>
          <Button
            variant="contained"
            color="error"
            onClick={() => confirmRemove && void handleRemove(confirmRemove)}
          >
            Remove
          </Button>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
