import { Typography } from "@mui/material";
import type { ReactNode } from "react";
import type { OiQueryError } from "../hooks/useOi";
import { ActionDialog } from "./ActionDialog";
import type { SafetyTier } from "./SafetyModeProvider";

interface Props {
  title: string;
  /** What the action does, stated as its consequence. */
  consequence: ReactNode;
  confirmLabel: string;
  safety: SafetyTier;
  loading: boolean;
  error: OiQueryError | null;
  onConfirm: () => void;
  onClose: () => void;
}

/** Asks the operator to confirm an action, stating its consequence. */
export function ConfirmDialog({ consequence, ...rest }: Props) {
  return (
    <ActionDialog {...rest} submitLabel={rest.confirmLabel} onSubmit={rest.onConfirm}>
      <Typography>{consequence}</Typography>
    </ActionDialog>
  );
}
