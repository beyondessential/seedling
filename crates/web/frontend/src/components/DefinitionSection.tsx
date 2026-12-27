import {
  Alert,
  Box,
  Button,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableRow,
  Typography,
} from "@mui/material";
import { useNavigate } from "react-router-dom";
import { CollapsibleSection } from "./CollapsibleSection";
import type {
  DefinitionActor,
  DefinitionProvenance,
  FaultRecord,
  UnreadableDefinition,
} from "../lib/types";

const mono = { fontFamily: "monospace" } as const;

function actorLabel(actor: DefinitionActor | null): string {
  if (!actor) return "unknown";
  const who = actor.display ?? actor.id ?? "unknown";
  return actor.kind ? `${who} (${actor.kind})` : who;
}

/** A metadata value: a string as written, any other scalar as text, and an
 *  array or table as JSON. */
function metadataText(value: unknown): string {
  if (typeof value === "string") return value;
  if (typeof value === "object" && value !== null) return JSON.stringify(value);
  return String(value);
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <TableRow>
      <TableCell sx={{ color: "text.secondary", width: 140 }}>{label}</TableCell>
      <TableCell>{children}</TableCell>
    </TableRow>
  );
}

/** Where the app's current definition came from. */
// spec: UI#app-definitions
export function DefinitionSection({
  appName,
  definition,
  canopyType,
  faults,
}: {
  appName: string;
  definition: DefinitionProvenance | UnreadableDefinition;
  canopyType?: string | null;
  faults: FaultRecord[];
}) {
  const navigate = useNavigate();
  const moved = faults.find((f) => f.kind === "definition_source_moved");
  const recordedReference =
    definition.kind === "fetched" ? definition.reference : null;

  // spec: UI#app-definitions
  // spec: APPS#unreadable-records
  // Nothing of a definition that could not be read is known, so the section
  // says so rather than describing what stands in for it.
  if (definition.kind === "unreadable") {
    return (
      <CollapsibleSection title="Definition">
        <Alert severity="error">
          The definition installed for this app could not be read:{" "}
          {definition.error}
        </Alert>
      </CollapsibleSection>
    );
  }

  return (
    <CollapsibleSection title="Definition">
      <TableContainer component={Paper} variant="outlined">
        <Table size="small">
          <TableBody>
            {definition.kind === "fetched" ? (
              <>
                <Row label="Source">
                  <Box component="span" sx={mono}>
                    {definition.reference}
                  </Box>
                </Row>
                <Row label="Digest">
                  <Box component="span" sx={mono}>
                    {definition.digest}
                  </Box>
                </Row>
              </>
            ) : definition.kind === "pushed" ? (
              <>
                <Row label="Source">
                  Pushed by <strong>{actorLabel(definition.pushed_by)}</strong>
                </Row>
                <Row label="Content hash">
                  <Box component="span" sx={mono}>
                    {definition.content_hash}
                  </Box>
                </Row>
                {definition.reported_origin && (
                  <Row label="Origin">
                    <Box component="span" sx={mono}>
                      {definition.reported_origin.url}
                    </Box>{" "}
                    <Box component="span" sx={{ ...mono, color: "text.secondary" }}>
                      @ {definition.reported_origin.revision}
                    </Box>{" "}
                    <Typography variant="caption" sx={{ color: "text.secondary" }}>
                      (reported by client)
                    </Typography>
                  </Row>
                )}
              </>
            ) : (
              <>
                <Row label="Source">
                  Built into Seedling{" "}
                  <Box component="span" sx={mono}>
                    {definition.seedling_version}
                  </Box>
                </Row>
                <Row label="Content hash">
                  <Box component="span" sx={mono}>
                    {definition.content_hash}
                  </Box>
                </Row>
              </>
            )}
            {definition.seedling_versions && (
              <Row label="Seedling">
                <Box component="span" sx={mono}>
                  {definition.seedling_versions}
                </Box>
              </Row>
            )}
            {/* spec: UI#app-definitions */}
            {definition.metadata && Object.keys(definition.metadata).length > 0 && (
              <Row label="Metadata">
                {Object.entries(definition.metadata).map(([key, value]) => (
                  <Box key={key} sx={mono}>
                    {key}: {metadataText(value)}
                  </Box>
                ))}
              </Row>
            )}
            {/* spec: UI#app-status */}
            {canopyType && (
              <Row label="Canopy type">
                <Box component="span" sx={mono}>
                  {canopyType}
                </Box>
              </Row>
            )}
          </TableBody>
        </Table>
      </TableContainer>
      {/* spec: UI#app-definitions */}
      {moved && (
        <Alert
          severity="warning"
          sx={{ mt: 1 }}
          action={
            recordedReference && (
              <Button
                color="inherit"
                size="small"
                onClick={() =>
                  navigate(
                    `/apps/${appName}/definition?reference=${encodeURIComponent(recordedReference)}`,
                  )
                }
              >
                Review
              </Button>
            )
          }
        >
          {moved.description}
        </Alert>
      )}
    </CollapsibleSection>
  );
}
