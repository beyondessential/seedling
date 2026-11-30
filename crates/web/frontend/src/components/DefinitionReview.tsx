import {
  Box,
  Button,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  Stack,
  Typography,
} from "@mui/material";
import type { ReactNode } from "react";
import type { OiQueryError } from "../hooks/useOi";
import type { ResolvedDefinition } from "../lib/definitionForms";
import { SolidActionButton } from "./ActionButton";
import { OiErrorAlert } from "./OiErrorAlert";

const mono = { fontFamily: "monospace" };

/** Where the definition about to be applied comes from: the GitHub folder
 *  and the commit it resolved to, or the reference to fetch. */
// spec: UI#definition-forms
export function DefinitionReview({ definition }: { definition: ResolvedDefinition }) {
  if (definition.kind === "reference") {
    return (
      <Typography variant="body2">
        Fetched from{" "}
        <Box component="span" sx={mono}>
          {definition.reference}
        </Box>
      </Typography>
    );
  }
  if (!definition.origin) return null;
  return (
    <Typography variant="body2">
      From{" "}
      <Box component="span" sx={{ ...mono, wordBreak: "break-all" }}>
        {definition.origin.url}
      </Box>{" "}
      at commit{" "}
      <Box component="span" sx={mono}>
        {definition.origin.revision}
      </Box>
    </Typography>
  );
}

/** The dialog a definition is reviewed in before it is applied: where it
 *  comes from, what the page shows of it, and the action that applies it. */
// spec: UI#definition-forms
export function DefinitionReviewDialog({
  definition,
  title,
  error,
  applying,
  applyLabel,
  applyingLabel,
  applyDisabled = false,
  onBack,
  onApply,
  children,
}: {
  /** The definition under review, or null while there is none to show. */
  definition: ResolvedDefinition | null;
  title: ReactNode;
  /** Why applying it failed. */
  error: OiQueryError | null;
  applying: boolean;
  applyLabel: string;
  applyingLabel: string;
  /** Whether what was reviewed rules applying out. */
  applyDisabled?: boolean;
  onBack: () => void;
  onApply: () => void;
  children: ReactNode;
}) {
  return (
    <Dialog open={definition !== null} onClose={() => !applying && onBack()} maxWidth="md" fullWidth>
      <DialogTitle>{title}</DialogTitle>
      <DialogContent dividers>
        <Stack spacing={2}>
          {error && <OiErrorAlert error={error} />}
          {definition && <DefinitionReview definition={definition} />}
          {children}
        </Stack>
      </DialogContent>
      <DialogActions>
        <Button onClick={onBack} disabled={applying}>
          Back
        </Button>
        <SolidActionButton safety="write" onClick={onApply} disabled={applying || applyDisabled}>
          {applying ? (
            <>
              <CircularProgress size={14} sx={{ mr: 1 }} /> {applyingLabel}
            </>
          ) : (
            applyLabel
          )}
        </SolidActionButton>
      </DialogActions>
    </Dialog>
  );
}
