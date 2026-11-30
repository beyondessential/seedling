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
import type { TemplatePreview } from "../lib/types";

const NAME_RE = /^[a-zA-Z][a-zA-Z0-9-]{1,61}[a-zA-Z0-9]$/;

function nameError(name: string): string | null {
  if (name.length === 0) return null;
  if (name.length < 3) return "Name must be at least 3 characters.";
  if (name.length > 63) return "Name must be at most 63 characters.";
  if (!NAME_RE.test(name))
    return "Name must start with a letter, end with a letter or digit, and contain only letters, digits, or hyphens.";
  return null;
}

const INITIAL = newBundle();

// spec: UI#definition-forms
export default function CreateApp() {
  const navigate = useNavigate();
  const { resolve, resolving, error: resolveError } = useResolveDefinition();
  const { execute: previewExec, loading: previewing, error: previewError } = useOiAction();
  const { execute: createExec, loading: creating, error: createError } = useOiAction();
  const [name, setName] = useState("");
  const [draft, setDraft] = useState<DefinitionDraft>(() => draftOf("editor", INITIAL));
  const [nameTouched, setNameTouched] = useState(false);
  const [review, setReview] = useState<{
    definition: ResolvedDefinition;
    preview: TemplatePreview;
  } | null>(null);

  const validationError = nameError(name);
  const busy = resolving || previewing || creating;
  const canReview =
    name.length > 0 && validationError === null && givesDefinition(draft, INITIAL) && !busy;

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

  const handleConfirm = async () => {
    if (!review) return;
    const created = await createExec("/apps/create", {
      app: name,
      ...definitionFields(review.definition),
    });
    if (created !== null) navigate(`/apps/${name}`);
  };

  const handleCancel = () => {
    setReview(null);
  };

  return (
    <Box
      sx={{
        p: 3,
        maxWidth: 960,
        mx: "auto",
        display: "flex",
        flexDirection: "column",
        gap: 2,
      }}
    >
      <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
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
        <Typography variant="body2">New app</Typography>
        <Box sx={{ flexGrow: 1 }} />
        <Button size="small" component={Link} to="/" disabled={busy}>
          Cancel
        </Button>
        <SolidActionButton
          safety="write"
          size="small"
          onClick={handleReview}
          disabled={!canReview}
        >
          {resolving ? "Downloading…" : previewing ? "Previewing…" : "Review & create"}
        </SolidActionButton>
      </Box>
      <Stack spacing={2}>
        {resolveError && <OiErrorAlert error={resolveError} />}
        {previewError && <OiErrorAlert error={previewError} />}

        <TextField
          label="App name"
          size="small"
          value={name}
          onChange={(e) => setName(e.target.value)}
          onBlur={() => setNameTouched(true)}
          error={nameTouched && validationError !== null}
          helperText={nameTouched ? (validationError ?? " ") : " "}
          sx={{ maxWidth: 400 }}
          autoFocus
          slotProps={{
            htmlInput: { style: { fontFamily: "monospace" } }
          }}
        />

        <DefinitionFormInput draft={draft} onChange={setDraft} />
      </Stack>
      <Dialog
        open={review !== null}
        onClose={() => !creating && handleCancel()}
        maxWidth="md"
        fullWidth
      >
        <DialogTitle>Review new app</DialogTitle>
        <DialogContent dividers>
          <Stack spacing={2}>
            {createError && <OiErrorAlert error={createError} />}
            <Typography variant="body2" sx={{
              color: "text.secondary"
            }}>
              Creating app{" "}
              <Box component="span" sx={{ fontFamily: "monospace", fontWeight: 500 }}>
                {name}
              </Box>
              . The app will be registered in the <code>NotInstalled</code> state;
              no resources start until you run install.
            </Typography>
            {review && <DefinitionReview definition={review.definition} />}
            {review && <ScriptInventory preview={review.preview} />}
          </Stack>
        </DialogContent>
        <DialogActions>
          <Button onClick={handleCancel} disabled={creating}>
            Back
          </Button>
          <SolidActionButton
            safety="write"
            onClick={handleConfirm}
            disabled={creating || review?.preview.script_error !== null}
          >
            {creating ? (
              <>
                <CircularProgress size={14} sx={{ mr: 1 }} /> Creating…
              </>
            ) : (
              "Create app"
            )}
          </SolidActionButton>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
