import {
  Box,
  Button,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  Stack,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { SolidActionButton } from "../components/ActionButton";
import { DefinitionFormInput } from "../components/DefinitionFormInput";
import { DefinitionReview } from "../components/DefinitionReview";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { ScriptInventory } from "../components/ScriptInventory";
import { useOiAction } from "../hooks/useOiAction";
import { useResolveDefinition } from "../hooks/useResolveDefinition";
import {
  type DefinitionDraft,
  type ResolvedDefinition,
  definitionFields,
  draftOf,
  givesDefinition,
  newBundle,
} from "../lib/definitionForms";
import { nameError } from "../lib/names";
import type { TemplatePreview } from "../lib/types";

const OPENED = draftOf("editor", newBundle());

const crumb = {
  color: "text.secondary",
  textDecoration: "none",
  "&:hover": { textDecoration: "underline" },
};

// spec: UI#definition-forms
export default function NewTemplate() {
  const navigate = useNavigate();
  const { resolve, resolving, error: resolveError } = useResolveDefinition();
  const { execute: previewExec, loading: previewing, error: previewError } = useOiAction();
  const { execute: createExec, loading: creating, error: createError } = useOiAction();
  const [name, setName] = useState("");
  const [nameTouched, setNameTouched] = useState(false);
  const [description, setDescription] = useState("");
  const [draft, setDraft] = useState<DefinitionDraft>(OPENED);
  const [review, setReview] = useState<{
    definition: ResolvedDefinition;
    preview: TemplatePreview;
  } | null>(null);

  const validationError = nameError(name);
  const busy = resolving || previewing || creating;
  const canReview =
    name.length > 0 && validationError === null && givesDefinition(draft, OPENED) && !busy;

  const handleReview = async () => {
    if (!canReview) return;
    const definition = await resolve(draft, null);
    if (!definition) return;
    const preview = (await previewExec(
      "/templates/preview",
      definitionFields(definition),
    )) as TemplatePreview | null;
    if (preview) setReview({ definition, preview });
  };

  const handleCreate = async () => {
    if (!review) return;
    const created = await createExec("/templates/create", {
      name,
      description: description.trim() === "" ? null : description.trim(),
      ...definitionFields(review.definition),
    });
    if (created !== null) navigate(`/templates/${name}`);
  };

  return (
    <Box sx={{ p: 3, maxWidth: 1200, mx: "auto", display: "flex", flexDirection: "column", gap: 2 }}>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
        <Typography component={Link} to="/templates" variant="body2" sx={crumb}>
          Templates
        </Typography>
        <Typography variant="body2" sx={{ color: "text.disabled" }}>
          /
        </Typography>
        <Typography variant="body2">New template</Typography>
        <Box sx={{ flexGrow: 1 }} />
        <Button size="small" component={Link} to="/templates" disabled={busy}>
          Cancel
        </Button>
        <SolidActionButton safety="write" size="small" onClick={handleReview} disabled={!canReview}>
          {resolving ? "Downloading…" : previewing ? "Previewing…" : "Review & create"}
        </SolidActionButton>
      </Box>
      <Stack spacing={2}>
        {resolveError && <OiErrorAlert error={resolveError} />}
        {previewError && <OiErrorAlert error={previewError} />}
        <TextField
          label="Template name"
          size="small"
          value={name}
          onChange={(e) => setName(e.target.value)}
          onBlur={() => setNameTouched(true)}
          error={nameTouched && validationError !== null}
          helperText={nameTouched ? (validationError ?? " ") : " "}
          sx={{ maxWidth: 400 }}
          autoFocus
          slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
        />
        <TextField
          label="Description (optional)"
          size="small"
          value={description}
          onChange={(e) => setDescription(e.target.value)}
          sx={{ maxWidth: 600 }}
        />
        <DefinitionFormInput draft={draft} onChange={setDraft} />
      </Stack>
      <Dialog open={review !== null} onClose={() => !creating && setReview(null)} maxWidth="md" fullWidth>
        <DialogTitle>Review new template</DialogTitle>
        <DialogContent dividers>
          <Stack spacing={2}>
            {createError && <OiErrorAlert error={createError} />}
            {review && <DefinitionReview definition={review.definition} />}
            {review && <ScriptInventory preview={review.preview} />}
          </Stack>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setReview(null)} disabled={creating}>
            Back
          </Button>
          <SolidActionButton safety="write" onClick={handleCreate} disabled={creating}>
            {creating ? (
              <>
                <CircularProgress size={14} sx={{ mr: 1 }} /> Creating…
              </>
            ) : (
              "Create template"
            )}
          </SolidActionButton>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
