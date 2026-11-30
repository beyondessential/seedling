import UploadFileIcon from "@mui/icons-material/UploadFile";
import {
  Alert,
  Autocomplete,
  Box,
  Button,
  CircularProgress,
  Stack,
  TextField,
  ToggleButton,
  ToggleButtonGroup,
  Typography,
} from "@mui/material";
import { useEffect, useRef, useState } from "react";
import { useOiAction } from "../hooks/useOiAction";
import { filesFromWire, toBase64 } from "../lib/bundle";
import {
  type DefinitionDraft,
  type DefinitionForm,
  isGithubFolderUrl,
  referenceFor,
} from "../lib/definitionForms";
import { BundleEditor } from "./BundleEditor";
import { OiErrorAlert } from "./OiErrorAlert";

const FORMS: { form: DefinitionForm; label: string }[] = [
  { form: "editor", label: "Editor" },
  { form: "archive", label: "Archive" },
  { form: "github", label: "GitHub folder" },
  { form: "reference", label: "Reference" },
];

const mono = { fontFamily: "monospace" };

/** The most bytes a request line to the web interface may hold. */
const REQUEST_LIMIT = 4 * 1024 * 1024;
/** The largest archive whose base64 fits a request line, with room left for
 *  the rest of the request. */
const ARCHIVE_LIMIT = Math.floor((REQUEST_LIMIT - 64 * 1024) / 4) * 3;

function ArchiveInput({
  archive,
  onChange,
}: {
  archive: DefinitionDraft["archive"];
  onChange: (archive: DefinitionDraft["archive"]) => void;
}) {
  const inputRef = useRef<HTMLInputElement>(null);
  const { execute, loading, error, clearError } = useOiAction();
  const [chosen, setChosen] = useState<string | null>(null);
  const [tooLarge, setTooLarge] = useState(false);
  // The archive last chosen: a reply for an earlier choice arriving after it
  // is dropped, so the files reviewed are always the chosen archive's.
  const latest = useRef<File | null>(null);

  // spec: UI#definition-forms
  // The web interface reads the archive as the daemon reads a fetched
  // definition, and says why when it refuses one.
  const choose = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    latest.current = file;
    onChange(null);
    setChosen(file.name);
    clearError();
    // An archive too large for the request line is refused before it is
    // read, rather than read, encoded and sent only to be turned away.
    setTooLarge(file.size > ARCHIVE_LIMIT);
    if (file.size > ARCHIVE_LIMIT) return;
    const bytes = new Uint8Array(await file.arrayBuffer());
    const result = (await execute("/archive/unpack", { archive: toBase64(bytes) })) as {
      bundle: Record<string, string>;
    } | null;
    if (latest.current !== file) return;
    if (result) onChange({ name: file.name, files: filesFromWire(result.bundle) });
  };

  return (
    <Stack spacing={1}>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
        <Button
          size="small"
          variant="outlined"
          startIcon={<UploadFileIcon fontSize="small" />}
          onClick={() => inputRef.current?.click()}
        >
          Choose archive
        </Button>
        <input
          ref={inputRef}
          type="file"
          aria-label="Definition archive"
          accept=".tar.gz,.tgz,application/gzip"
          style={{ display: "none" }}
          onChange={choose}
        />
        {chosen && (
          <Typography variant="body2" sx={mono}>
            {chosen}
          </Typography>
        )}
        {loading && <CircularProgress size={16} />}
      </Box>
      {tooLarge && (
        <Alert severity="error">
          {chosen} is larger than any definition archive can be.
        </Alert>
      )}
      {error && <OiErrorAlert error={error} />}
      {archive && (
        <Box component="ul" sx={{ m: 0, pl: 3, ...mono, fontSize: 13 }}>
          {archive.files.map((f) => (
            <li key={f.path}>{f.path}</li>
          ))}
        </Box>
      )}
    </Stack>
  );
}

function ReferenceInput({
  value,
  onChange,
  repository,
  currentTag,
}: {
  value: string;
  onChange: (value: string) => void;
  repository: string | null;
  currentTag: string | null;
}) {
  const { execute, loading, error } = useOiAction();
  const [tags, setTags] = useState<string[]>([]);
  // A bare tag needs a recorded repository to complete it.
  const incomplete = value.trim() !== "" && referenceFor(value, repository) === null;

  useEffect(() => {
    if (!repository) return;
    void execute("/registries/tags", { repository }).then((r) => {
      if (r) setTags((r as { tags: string[] }).tags);
    });
  }, [repository, execute]);

  return (
    <Stack spacing={1}>
      {error && <OiErrorAlert error={error} />}
      <Autocomplete
        freeSolo
        options={tags}
        loading={loading}
        inputValue={value}
        onInputChange={(_, v) => onChange(v)}
        renderOption={(props, option) => (
          <li {...props} key={option}>
            <Box component="span" sx={{ ...mono, flexGrow: 1 }}>
              {option}
            </Box>
            {option === currentTag && (
              <Box component="span" sx={{ color: "text.secondary", fontSize: 12 }}>
                current
              </Box>
            )}
          </li>
        )}
        renderInput={(params) => (
          <TextField
            {...params}
            label={repository ? "Tag or reference" : "Reference"}
            size="small"
            error={incomplete}
            helperText={repository ?? "A complete reference, with registry and tag"}
            slotProps={{
              ...params.slotProps,
              htmlInput: { ...params.slotProps.htmlInput, style: mono },
              formHelperText: { sx: mono },
            }}
          />
        )}
      />
    </Stack>
  );
}

/** Take a definition in any of its forms. */
// spec: UI#definition-forms
export function DefinitionFormInput({
  draft,
  onChange,
  repository = null,
  currentTag = null,
  editorHeight,
}: {
  draft: DefinitionDraft;
  /** Called with an update to the draft as it stands when it is applied,
   *  so an archive that is read after another edit does not undo it. */
  onChange: (update: (draft: DefinitionDraft) => DefinitionDraft) => void;
  /** The repository the current definition was fetched from, whose tags
   *  are offered. */
  repository?: string | null;
  currentTag?: string | null;
  editorHeight?: string;
}) {
  const set = (over: Partial<DefinitionDraft>) => onChange((current) => ({ ...current, ...over }));
  const badUrl = draft.githubUrl.trim() !== "" && !isGithubFolderUrl(draft.githubUrl);

  return (
    <Stack spacing={2}>
      <Box>
        <Typography variant="caption" sx={{ color: "text.secondary", display: "block", mb: 0.5 }}>
          Definition
        </Typography>
        <ToggleButtonGroup
          size="small"
          exclusive
          aria-label="Definition form"
          value={draft.form}
          onChange={(_, form: DefinitionForm | null) => form && set({ form })}
        >
          {FORMS.map(({ form, label }) => (
            <ToggleButton key={form} value={form}>
              {label}
            </ToggleButton>
          ))}
        </ToggleButtonGroup>
      </Box>
      {draft.form === "editor" && (
        <BundleEditor
          files={draft.files}
          onChange={(files) => set({ files })}
          minHeight={editorHeight}
        />
      )}
      {draft.form === "archive" && (
        <ArchiveInput archive={draft.archive} onChange={(archive) => set({ archive })} />
      )}
      {draft.form === "github" && (
        <TextField
          label="GitHub folder URL"
          size="small"
          value={draft.githubUrl}
          onChange={(e) => set({ githubUrl: e.target.value })}
          placeholder="https://github.com/owner/repo/tree/ref/folder"
          error={badUrl}
          helperText={badUrl ? "Not a GitHub folder URL" : " "}
          slotProps={{
            inputLabel: { shrink: true },
            htmlInput: { style: mono },
          }}
        />
      )}
      {draft.form === "reference" && (
        <ReferenceInput
          value={draft.reference}
          onChange={(reference) => set({ reference })}
          repository={repository}
          currentTag={currentTag}
        />
      )}
    </Stack>
  );
}
