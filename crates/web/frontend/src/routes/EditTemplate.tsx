import {
  Box,
  Button,
  CircularProgress,
  Stack,
  TextField,
  Typography,
} from "@mui/material";
import { useEffect, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { SolidActionButton } from "../components/ActionButton";
import { DefinitionFormInput } from "../components/DefinitionFormInput";
import { DefinitionReviewDialog } from "../components/DefinitionReview";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { ScriptInventory } from "../components/ScriptInventory";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import { useResolveDefinition } from "../hooks/useResolveDefinition";
import { filesFromWire } from "../lib/bundle";
import {
  type DefinitionDraft,
  type ResolvedDefinition,
  definitionFields,
  draftForUpdate,
  givesDefinition,
  splitReference,
} from "../lib/definitionForms";
import type { Template, TemplateBundleResponse, TemplatePreview } from "../lib/types";

const crumb = {
  color: "text.secondary",
  textDecoration: "none",
  "&:hover": { textDecoration: "underline" },
};

// spec: UI#definition-forms
export default function EditTemplate() {
  const { name = "" } = useParams<{ name: string }>();
  const navigate = useNavigate();

  const {
    data,
    loading: fetching,
    error: fetchError,
  } = useOiQuery<Template>("/templates/show", { name });
  // spec: UI#bundle-editor
  // Nothing is applied until the template's own files have been read.
  const { data: current, error: bundleError } = useOiQuery<TemplateBundleResponse>(
    "/templates/bundle",
    { name },
  );

  const { resolve, resolving, error: resolveError } = useResolveDefinition();
  const { execute: previewExec, loading: previewing, error: previewError } = useOiAction();
  const { execute: saveExec, loading: saving, error: saveError } = useOiAction();

  // Null until the template has been read, so its description is never
  // taken for an edit before it has been filled in.
  const [description, setDescription] = useState<string | null>(null);
  const [opened, setOpened] = useState<DefinitionDraft | null>(null);
  const [draft, setDraft] = useState<DefinitionDraft | null>(null);
  const [review, setReview] = useState<{
    definition: ResolvedDefinition;
    preview: TemplatePreview;
  } | null>(null);

  useEffect(() => {
    if (data) setDescription(data.description ?? "");
  }, [data]);

  useEffect(() => {
    if (!current || opened) return;
    const own = draftForUpdate(current.provenance, filesFromWire(current.bundle));
    setOpened(own);
    setDraft(own);
  }, [current, opened]);

  const recorded =
    current?.provenance.kind === "fetched" ? splitReference(current.provenance.reference) : null;
  const repository = recorded?.repository ?? null;
  const gives = draft !== null && opened !== null && givesDefinition(draft, opened, repository);
  const originalDescription = data?.description ?? null;
  // Trimmed as the new template page trims it, so both store the same text.
  const newDescription =
    description === null || description.trim() === "" ? null : description.trim();
  const describes = data != null && description !== null && newDescription !== originalDescription;
  const busy = resolving || previewing || saving;
  const canSave = !busy && draft !== null && data != null && (gives || describes);

  const save = async (definition: ResolvedDefinition | null) => {
    const result = await saveExec("/templates/update", {
      name,
      ...(definition ? definitionFields(definition) : {}),
      ...(describes ? { description: newDescription } : {}),
    });
    if (result !== null) navigate(`/templates/${name}`);
  };

  const handleSave = async () => {
    if (!canSave || !draft) return;
    if (!gives) {
      await save(null);
      return;
    }
    const definition = await resolve(draft, repository);
    if (!definition) return;
    const preview = (await previewExec(
      "/templates/preview",
      definitionFields(definition),
    )) as TemplatePreview | null;
    if (preview) setReview({ definition, preview });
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
        <Typography component={Link} to={`/templates/${name}`} variant="body2" sx={crumb}>
          {name}
        </Typography>
        <Typography variant="body2" sx={{ color: "text.disabled" }}>
          /
        </Typography>
        <Typography variant="body2">Edit</Typography>
        <Box sx={{ flexGrow: 1 }} />
        <Button size="small" onClick={() => navigate(`/templates/${name}`)} disabled={busy}>
          Cancel
        </Button>
        <SolidActionButton safety="write" size="small" onClick={handleSave} disabled={!canSave}>
          {resolving
            ? "Downloading…"
            : previewing
              ? "Previewing…"
              : saving
                ? "Saving…"
                : gives
                  ? "Review & save"
                  : describes
                    ? "Save"
                    : "No changes"}
        </SolidActionButton>
      </Box>
      <Stack spacing={1}>
        {fetchError && <OiErrorAlert error={fetchError} />}
        {bundleError && <OiErrorAlert error={bundleError} />}
        {resolveError && <OiErrorAlert error={resolveError} />}
        {previewError && <OiErrorAlert error={previewError} />}
        {saveError && !review && <OiErrorAlert error={saveError} />}
      </Stack>
      {fetching && !data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {data && draft && (
        <>
          <TextField
            label="Description"
            size="small"
            value={description ?? ""}
            onChange={(e) => setDescription(e.target.value)}
            sx={{ maxWidth: 600 }}
          />
          <DefinitionFormInput
            draft={draft}
            onChange={(update) => setDraft((current) => current && update(current))}
            repository={repository}
            currentTag={recorded?.tag ?? null}
            editorHeight="60vh"
          />
        </>
      )}
      <DefinitionReviewDialog
        definition={review?.definition ?? null}
        title={
          <>
            Review changes ·{" "}
            <Box component="span" sx={{ fontFamily: "monospace" }}>
              {name}
            </Box>
          </>
        }
        error={saveError}
        applying={saving}
        applyLabel="Save"
        applyingLabel="Saving…"
        onBack={() => setReview(null)}
        onApply={() => review && void save(review.definition)}
      >
        {review && <ScriptInventory preview={review.preview} />}
      </DefinitionReviewDialog>
    </Box>
  );
}
