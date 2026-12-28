import { Box, Button, Dialog, DialogActions, DialogContent, DialogTitle } from "@mui/material";
import type { ReactNode } from "react";
import type { OiQueryError } from "../hooks/useOi";
import { SolidActionButton } from "./ActionButton";
import type { SafetyTier } from "./SafetyModeProvider";
import { OiErrorAlert } from "./OiErrorAlert";

interface Props {
  title: ReactNode;
  children: ReactNode;
  submitLabel: string;
  /** The tier the submit control needs, so it disables itself outside it. */
  safety: SafetyTier;
  /** Whether the form holds what the request needs. */
  canSubmit?: boolean;
  maxWidth?: "sm" | "md";
  /** The space above the content, which a field there needs for its label. */
  pt?: number;
  /** Another way out of the dialog, shown apart from Cancel and the submit
   *  control. */
  aside?: ReactNode;
  /** A request is in flight. */
  loading: boolean;
  /** The server's answer to the last attempt, left on screen so the operator
   *  can change the request and try again. */
  error: OiQueryError | null;
  onSubmit: () => void;
  onClose: () => void;
}

/** A dialog that holds one request: its fields, the server's refusal, and a
 *  submit control behind the request's safety tier. Mount it only while open,
 *  so each opening starts from a clean form. */
export function ActionDialog({
  title,
  children,
  submitLabel,
  safety,
  canSubmit = true,
  maxWidth = "sm",
  pt = 1,
  aside,
  loading,
  error,
  onSubmit,
  onClose,
}: Props) {
  return (
    <Dialog open onClose={loading ? undefined : onClose} fullWidth maxWidth={maxWidth}>
      <DialogTitle>{title}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, pt }}>
          {children}
          {error && <OiErrorAlert error={error} />}
        </Box>
      </DialogContent>
      <DialogActions>
        {aside && <Box sx={{ mr: "auto" }}>{aside}</Box>}
        <Button onClick={onClose} disabled={loading}>
          Cancel
        </Button>
        <SolidActionButton
          safety={safety}
          color={safety === "dangerous" ? "error" : undefined}
          disabled={loading || !canSubmit}
          onClick={onSubmit}
        >
          {submitLabel}
        </SolidActionButton>
      </DialogActions>
    </Dialog>
  );
}
