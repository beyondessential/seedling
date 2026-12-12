import {
  Alert,
  Box,
  Chip,
  Paper,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  Typography,
} from "@mui/material";
import type { PlanDiffEntry, PlanResponse } from "../lib/types";

interface Props {
  plan: PlanResponse;
  /** Image refs the proposed script's handlers might pull, minus those
   * already present locally or pinned to the app. Empty or missing means
   * nothing to warn about. */
  unwarmedHandlerImages?: string[];
}

// spec: UI#images
export function PlanDiff({ plan, unwarmedHandlerImages }: Props) {
  const diff = plan.diff ?? [];
  const gates = plan.gates_would_run ?? [];
  const errors = plan.errors ?? [];
  const rejections = plan.rejections ?? [];
  const unwarmed = unwarmedHandlerImages ?? [];

  return (
    <Stack spacing={2}>
      {errors.length > 0 &&
        errors.map((e, i) => (
          <Alert key={i} severity="error" sx={{ fontFamily: "monospace" }}>
            {e}
          </Alert>
        ))}
      {plan.awaiting_param && (
        <Alert severity="warning">
          Needs a value for{" "}
          <Box component="span" sx={{ fontFamily: "monospace" }}>
            {plan.awaiting_param}
          </Box>
        </Alert>
      )}
      {/* spec: UI#app-definitions */}
      {rejections.map((r) => (
        <Alert key={r.name} severity="error">
          <Box component="span" sx={{ fontFamily: "monospace" }}>
            {r.name}
          </Box>
          : {r.reason}
        </Alert>
      ))}
      {unwarmed.length > 0 && (
        <Alert severity="warning">
          <Typography variant="body2" sx={{ mb: 0.5 }}>
            The proposed script's handlers may pull the following image
            {unwarmed.length === 1 ? "" : "s"} at action time:
          </Typography>
          <Stack spacing={0.25}>
            {unwarmed.map((r) => (
              <Typography
                key={r}
                variant="caption"
                sx={{ fontFamily: "monospace" }}
              >
                {r}
              </Typography>
            ))}
          </Stack>
          <Typography
            variant="caption"
            sx={{ mt: 0.5, display: "block", color: "text.secondary" }}
          >
            Consider warming them from the app's Images section before
            invoking handlers that rely on them.
          </Typography>
        </Alert>
      )}
      <Box>
        <Typography
          variant="caption"
          sx={{
            color: "text.secondary",
            display: "block",
            mb: 0.5
          }}>
          Resource changes ({diff.length})
        </Typography>
        {diff.length === 0 ? (
          <Typography
            variant="body2"
            sx={{
              color: "text.disabled",
              fontStyle: "italic"
            }}>
            No resource changes.
          </Typography>
        ) : (
          <TableContainer component={Paper} variant="outlined">
            <Table size="small">
              <TableHead>
                <TableRow>
                  <TableCell>Change</TableCell>
                  <TableCell>Type</TableCell>
                  <TableCell>Name</TableCell>
                  <TableCell>Fields</TableCell>
                </TableRow>
              </TableHead>
              <TableBody>
                {diff.map((entry) => (
                  <TableRow
                    key={`${entry.change}/${entry.resource_type}/${entry.resource_name}`}
                  >
                    <TableCell>
                      <Chip
                        label={entry.change}
                        size="small"
                        color={changeColor(entry.change)}
                        variant="outlined"
                      />
                    </TableCell>
                    <TableCell>
                      <Chip
                        label={entry.resource_type}
                        size="small"
                        variant="outlined"
                      />
                    </TableCell>
                    <TableCell sx={{ fontFamily: "monospace" }}>
                      {entry.resource_name}
                    </TableCell>
                    <TableCell
                      sx={{
                        fontFamily: "monospace",
                        color: "text.secondary",
                        fontSize: "0.75rem",
                      }}
                    >
                      {entry.fields?.join(", ") ?? ""}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </TableContainer>
        )}
      </Box>
      {gates.length > 0 && (
        <Box>
          <Typography
            variant="caption"
            sx={{
              color: "text.secondary",
              display: "block",
              mb: 0.5
            }}>
            Gates that would run ({gates.length})
          </Typography>
          <Stack direction="row" spacing={0.5} sx={{ flexWrap: "wrap", gap: 0.5 }}>
            {gates.map((g) => (
              <Chip
                key={g}
                label={g}
                size="small"
                sx={{ fontFamily: "monospace" }}
              />
            ))}
          </Stack>
        </Box>
      )}
    </Stack>
  );
}

function changeColor(change: PlanDiffEntry["change"]): "success" | "warning" | "error" | "default" {
  switch (change) {
    case "added":
      return "success";
    case "modified":
      return "warning";
    case "removed":
      return "error";
    default:
      return "default";
  }
}
