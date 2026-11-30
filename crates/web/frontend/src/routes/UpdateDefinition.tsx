import AddIcon from "@mui/icons-material/Add";
import ClearIcon from "@mui/icons-material/Clear";
import {
  Box,
  Button,
  Checkbox,
  CircularProgress,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  FormControlLabel,
  IconButton,
  Stack,
  TextField,
  Tooltip,
  Typography,
} from "@mui/material";
import { useEffect, useState } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router-dom";
import { SolidActionButton } from "../components/ActionButton";
import { DefinitionFormInput } from "../components/DefinitionFormInput";
import { DefinitionReview } from "../components/DefinitionReview";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { PlanDiff } from "../components/PlanDiff";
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
import type {
  AppBundleResponse,
  DiscoverResponse,
  ImagePin,
  ImageSummary,
  ParamChanges,
  PlanResponse,
} from "../lib/types";

/** A parameter change being drafted: a value to set, or an unset. */
interface ParamDraft {
  name: string;
  value: string;
  unset: boolean;
}

/** The change the drafts make, or why they cannot be sent: rows with no name
 *  are left out, and a name given twice would be one change made twice. */
export function paramChangesOf(
  drafts: ParamDraft[],
): { changes: ParamChanges | null; duplicate: string | null } {
  const changes: ParamChanges = {};
  for (const d of drafts) {
    const name = d.name.trim();
    if (!name) continue;
    if (name in changes) return { changes: null, duplicate: name };
    changes[name] = d.unset ? null : d.value;
  }
  return { changes: Object.keys(changes).length > 0 ? changes : null, duplicate: null };
}

const crumb = {
  color: "text.secondary",
  textDecoration: "none",
  "&:hover": { textDecoration: "underline" },
};

type Execute = (method: string, params: unknown) => Promise<unknown | null>;

/** The images the proposed definition's handlers might pull that are
 *  neither present nor pinned. Advisory: any failure gives none. */
// spec: UI#images
async function unwarmedImages(
  execute: Execute,
  app: string,
  proposed: Record<string, unknown>,
): Promise<string[]> {
  const [discovered, images, pins] = (await Promise.all([
    execute("/apps/images/discover", { app, ...proposed, lenient: true }),
    execute("/images/list", {}),
    execute("/images/pins/list", { app }),
  ])) as [DiscoverResponse | null, { images: ImageSummary[] } | null, { pins: ImagePin[] } | null];
  if (!discovered || !images || !pins) return [];
  const present = new Set<string>();
  for (const img of images.images) {
    for (const t of img.tags) present.add(t);
    for (const d of img.digests) present.add(d.reference);
  }
  for (const p of pins.pins) present.add(p.reference);
  return discovered.all_images.filter((r) => !present.has(r));
}

// spec: UI#app-definitions
// spec: UI#definition-forms
export default function UpdateDefinition() {
  const { name = "" } = useParams<{ name: string }>();
  const [search] = useSearchParams();
  const navigate = useNavigate();

  // spec: UI#bundle-editor
  // Nothing is applied until the definition's own files have been read: the
  // editor starts from them, and the form opens on the one they came from.
  const {
    data: current,
    loading: fetching,
    error: fetchError,
  } = useOiQuery<AppBundleResponse>("/apps/bundle", { app: name });

  const { resolve, resolving, error: resolveError } = useResolveDefinition();
  const { execute: planExec, loading: planning, error: planError } = useOiAction();
  const { execute: discoverExec } = useOiAction();
  const { execute: saveExec, loading: saving, error: saveError } = useOiAction();

  const [opened, setOpened] = useState<DefinitionDraft | null>(null);
  const [draft, setDraft] = useState<DefinitionDraft | null>(null);
  const [drafts, setDrafts] = useState<ParamDraft[]>([]);
  const [review, setReview] = useState<{
    definition: ResolvedDefinition;
    plan: PlanResponse;
    unwarmed: string[];
    /** The parameter changes the plan was made with, which are the ones
     *  applied, whatever the fields hold by then. */
    changes: ParamChanges | null;
  } | null>(null);

  const preselect = search.get("reference");
  useEffect(() => {
    if (!current || draft) return;
    const own = draftForUpdate(current.provenance, filesFromWire(current.bundle));
    setOpened(own);
    // A tag passed in, such as one that has moved, is the change to review.
    setDraft(
      preselect
        ? { ...own, form: "reference", reference: splitReference(preselect).tag ?? preselect }
        : own,
    );
  }, [current, draft, preselect]);

  const recorded =
    current?.provenance.kind === "fetched" ? splitReference(current.provenance.reference) : null;
  const repository = recorded?.repository ?? null;
  const { changes, duplicate } = paramChangesOf(drafts);
  const gives = draft !== null && opened !== null && givesDefinition(draft, opened, repository);
  const busy = resolving || planning || saving;
  const canReview = gives && duplicate === null && !busy;

  const changeDraft = (index: number, over: Partial<ParamDraft>) =>
    setDrafts(drafts.map((d, i) => (i === index ? { ...d, ...over } : d)));

  const handleReview = async () => {
    if (!draft || !canReview) return;
    const planned = changes;
    const definition = await resolve(draft, repository);
    if (!definition) return;
    const proposed = definitionFields(definition, "proposed_");
    const plan = (await planExec("/apps/plan", {
      app: name,
      ...proposed,
      ...(planned ? { proposed_params: planned } : {}),
    })) as PlanResponse | null;
    if (!plan) return;
    const unwarmed =
      (plan.errors?.length ?? 0) === 0 ? await unwarmedImages(discoverExec, name, proposed) : [];
    setReview({ definition, plan, unwarmed, changes: planned });
  };

  const handleApply = async () => {
    if (!review) return;
    // spec: UI#definition-forms
    // The definition and parameters reviewed are the ones applied: a GitHub
    // folder is not downloaded again, and a field edited while the plan was
    // being made does not reach the update unplanned.
    const result = await saveExec("/apps/update", {
      app: name,
      ...definitionFields(review.definition),
      ...(review.changes ? { params: review.changes } : {}),
    });
    if (result !== null) navigate(`/apps/${name}`);
  };

  const rejected =
    (review?.plan.errors?.length ?? 0) > 0 || (review?.plan.rejections?.length ?? 0) > 0;

  return (
    <Box sx={{ p: 3, maxWidth: 1200, mx: "auto", display: "flex", flexDirection: "column", gap: 2 }}>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
        <Typography component={Link} to="/" variant="body2" sx={crumb}>
          Apps
        </Typography>
        <Typography variant="body2" sx={{ color: "text.disabled" }}>
          /
        </Typography>
        <Typography component={Link} to={`/apps/${name}`} variant="body2" sx={crumb}>
          {name}
        </Typography>
        <Typography variant="body2" sx={{ color: "text.disabled" }}>
          /
        </Typography>
        <Typography variant="body2">Update definition</Typography>
        <Box sx={{ flexGrow: 1 }} />
        <Button size="small" onClick={() => navigate(`/apps/${name}`)} disabled={busy}>
          Cancel
        </Button>
        <SolidActionButton safety="write" size="small" onClick={handleReview} disabled={!canReview}>
          {resolving
            ? "Downloading…"
            : planning
              ? "Planning…"
              : !draft
                ? fetchError
                  ? "Unavailable"
                  : "Loading…"
                : !gives
                  ? "No changes"
                  : "Review & apply"}
        </SolidActionButton>
      </Box>
      <Stack spacing={1}>
        {fetchError && <OiErrorAlert error={fetchError} />}
        {resolveError && <OiErrorAlert error={resolveError} />}
        {planError && <OiErrorAlert error={planError} />}
      </Stack>
      {fetching && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {draft && (
        <>
          <DefinitionFormInput
            draft={draft}
            onChange={(update) => setDraft((current) => current && update(current))}
            repository={repository}
            currentTag={recorded?.tag ?? null}
            editorHeight="60vh"
          />
          <Stack spacing={1}>
            {drafts.map((d, i) => (
              <Box key={i} sx={{ display: "flex", gap: 1, alignItems: "flex-start" }}>
                <TextField
                  label="Param"
                  size="small"
                  value={d.name}
                  onChange={(e) => changeDraft(i, { name: e.target.value })}
                  error={duplicate !== null && d.name.trim() === duplicate}
                  helperText={
                    duplicate !== null && d.name.trim() === duplicate
                      ? "Named more than once"
                      : undefined
                  }
                />
                <TextField
                  label="Value"
                  size="small"
                  value={d.value}
                  disabled={d.unset || !d.name.trim()}
                  onChange={(e) => changeDraft(i, { value: e.target.value })}
                />
                <FormControlLabel
                  control={
                    <Checkbox
                      size="small"
                      checked={d.unset}
                      onChange={(e) => changeDraft(i, { unset: e.target.checked })}
                    />
                  }
                  label="Unset"
                />
                <Tooltip title="Remove this change">
                  <IconButton
                    size="small"
                    aria-label="Remove this change"
                    onClick={() => setDrafts(drafts.filter((_, j) => j !== i))}
                  >
                    <ClearIcon fontSize="small" />
                  </IconButton>
                </Tooltip>
              </Box>
            ))}
            <Box>
              <Button
                size="small"
                startIcon={<AddIcon fontSize="small" />}
                onClick={() => setDrafts([...drafts, { name: "", value: "", unset: false }])}
              >
                Change a param
              </Button>
            </Box>
          </Stack>
        </>
      )}
      <Dialog open={review !== null} onClose={() => !saving && setReview(null)} maxWidth="md" fullWidth>
        <DialogTitle>
          Review changes ·{" "}
          <Box component="span" sx={{ fontFamily: "monospace" }}>
            {name}
          </Box>
        </DialogTitle>
        <DialogContent dividers>
          <Stack spacing={2}>
            {saveError && <OiErrorAlert error={saveError} />}
            {review && <DefinitionReview definition={review.definition} />}
            {review && <PlanDiff plan={review.plan} unwarmedHandlerImages={review.unwarmed} />}
          </Stack>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setReview(null)} disabled={saving}>
            Back
          </Button>
          <SolidActionButton safety="write" onClick={handleApply} disabled={saving || rejected}>
            {saving ? (
              <>
                <CircularProgress size={14} sx={{ mr: 1 }} /> Applying…
              </>
            ) : (
              "Apply"
            )}
          </SolidActionButton>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
