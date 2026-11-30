import UploadFileIcon from "@mui/icons-material/UploadFile";
import {
  Alert,
  Autocomplete,
  Box,
  Button,
  Stack,
  TextField,
  ToggleButton,
  ToggleButtonGroup,
  Typography,
} from "@mui/material";
import { useEffect, useRef, useState } from "react";
import { useOiAction } from "../hooks/useOiAction";
import { readArchive } from "../lib/archive";
import {
  type DefinitionDraft,
  type DefinitionForm,
  isGithubFolderUrl,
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

function ArchiveInput({
  archive,
  onChange,
}: {
  archive: DefinitionDraft["archive"];
  onChange: (archive: DefinitionDraft["archive"]) => void;
}) {
  const inputRef = useRef<HTMLInputElement>(null);
  const [problem, setProblem] = useState<string | null>(null);

  const choose = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    try {
      const files = await readArchive(new Uint8Array(await file.arrayBuffer()));
      setProblem(null);
      onChange({ name: file.name, files });
    } catch (err) {
      // spec: UI#definition-forms
      setProblem(`${file.name}: ${err instanceof Error ? err.message : String(err)}`);
      onChange(null);
    }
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
        {archive && (
          <Typography variant="body2" sx={mono}>
            {archive.name}
          </Typography>
        )}
      </Box>
      {problem && <Alert severity="error">{problem}</Alert>}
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
  onChange: (draft: DefinitionDraft) => void;
  /** The repository the current definition was fetched from, whose tags
   *  are offered. */
  repository?: string | null;
  currentTag?: string | null;
  editorHeight?: string;
}) {
  const set = (over: Partial<DefinitionDraft>) => onChange({ ...draft, ...over });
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
