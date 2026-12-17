import {
  Box,
  Chip,
  MenuItem,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  TextField,
  Typography,
} from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import { formatRelative } from "../../lib/relative";
import type { PostgresCatalog, PostgresCatalogEntry, PostgresCatalogKind } from "../../lib/types";
import { OutlinedActionButton } from "../ActionButton";
import { ActionDialog } from "../ActionDialog";
import { ConfirmDialog } from "../ConfirmDialog";

const monoSx = { fontFamily: "monospace" };

/** `NAME=value` lines as the map the method takes, or the line that is not
 *  one. A blank line is skipped. */
export function parseEnv(text: string): Record<string, string> | string {
  const env: Record<string, string> = {};
  for (const line of text.split("\n")) {
    if (line.trim() === "") continue;
    const at = line.indexOf("=");
    if (at <= 0) return `"${line.trim()}" is not NAME=value`;
    env[line.slice(0, at).trim()] = line.slice(at + 1);
  }
  return env;
}

const lines = (text: string) =>
  text
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l !== "");

// spec: UI#postgres
function AddEntryDialog({ onDone, onClose }: { onDone: () => void; onClose: () => void }) {
  const { execute, loading, error } = useOiAction();
  const [kind, setKind] = useState<PostgresCatalogKind>("extension");
  const [major, setMajor] = useState("");
  const [name, setName] = useState("");
  const [image, setImage] = useState("");
  const [libraryDirs, setLibraryDirs] = useState("");
  const [env, setEnv] = useState("");

  const majorNumber = Number(major.trim());
  const majorOk = major.trim() !== "" && Number.isInteger(majorNumber) && majorNumber > 0;
  const parsedEnv = parseEnv(env);
  const envBad = typeof parsedEnv === "string";
  const extension = kind === "extension";
  const canSubmit =
    majorOk && image.trim() !== "" && (!extension || name.trim() !== "") && !envBad;

  const submit = async () => {
    if (typeof parsedEnv === "string") return;
    const params: Record<string, unknown> = {
      kind,
      major: majorNumber,
      image: image.trim(),
    };
    if (extension) {
      params.name = name.trim();
      // Leaving both out lets an entry that replaces a fetched one keep the
      // fetched entry's, so they are sent only when given.
      if (lines(libraryDirs).length > 0) params.library_dirs = lines(libraryDirs);
      if (Object.keys(parsedEnv).length > 0) params.env = parsedEnv;
    }
    if ((await execute("/postgres/catalog/add", params)) === null) return;
    onDone();
  };

  return (
    <ActionDialog
      title="Add a catalog entry"
      submitLabel="Add"
      safety="write"
      canSubmit={canSubmit}
      loading={loading}
      error={error}
      onSubmit={submit}
      onClose={onClose}
    >
      <TextField
        select
        label="Kind"
        size="small"
        value={kind}
        onChange={(e) => setKind(e.target.value as PostgresCatalogKind)}
      >
        <MenuItem value="extension">extension</MenuItem>
        <MenuItem value="base">base</MenuItem>
      </TextField>
      <TextField
        label="Major version"
        size="small"
        value={major}
        onChange={(e) => setMajor(e.target.value)}
      />
      {extension && (
        <TextField
          label="Extension name"
          size="small"
          value={name}
          onChange={(e) => setName(e.target.value)}
        />
      )}
      <TextField
        label="Image"
        size="small"
        value={image}
        onChange={(e) => setImage(e.target.value)}
      />
      {extension && (
        <>
          <TextField
            label="Library directories"
            size="small"
            multiline
            minRows={2}
            value={libraryDirs}
            onChange={(e) => setLibraryDirs(e.target.value)}
            helperText="One path within the image per line."
          />
          <TextField
            label="Environment"
            size="small"
            multiline
            minRows={2}
            value={env}
            onChange={(e) => setEnv(e.target.value)}
            error={envBad}
            helperText={envBad ? parsedEnv : "One NAME=value per line."}
          />
        </>
      )}
    </ActionDialog>
  );
}

function RemoveEntryDialog({
  entry,
  onDone,
  onClose,
}: {
  entry: PostgresCatalogEntry;
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const submit = async () => {
    const params: Record<string, unknown> = { kind: entry.kind, major: entry.major };
    if (entry.name !== null) params.name = entry.name;
    if ((await execute("/postgres/catalog/remove", params)) === null) return;
    onDone();
  };
  const what = entry.name ?? "base image";
  return (
    <ConfirmDialog
      title={`Remove ${what} for ${entry.major}?`}
      consequence={
        entry.replaces
          ? `The host catalog's own entry, ${entry.replaces}, takes its place.`
          : "The host catalog no longer lists it."
      }
      confirmLabel="Remove"
      safety="dangerous"
      loading={loading}
      error={error}
      onConfirm={submit}
      onClose={onClose}
    />
  );
}

/** The host catalog, with the operator's own entries marked and removable. */
// spec: UI#postgres
export function CatalogSection({
  catalog,
  onChanged,
}: {
  catalog: PostgresCatalog;
  onChanged: () => void;
}) {
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<PostgresCatalogEntry | null>(null);
  const done = () => {
    setAdding(false);
    setRemoving(null);
    onChanged();
  };
  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1, mb: 1 }}>
        <Typography variant="h6" sx={{ flexGrow: 1 }}>
          Catalog
        </Typography>
        <Typography variant="body2" sx={{ color: "text.secondary" }}>
          {catalog.fetched_at ? `fetched ${formatRelative(catalog.fetched_at)}` : "not fetched yet"}
        </Typography>
        <OutlinedActionButton safety="write" size="small" onClick={() => setAdding(true)}>
          Add
        </OutlinedActionButton>
      </Box>
      <TableContainer component={Paper} variant="outlined">
        <Table size="small">
          <TableHead>
            <TableRow>
              <TableCell>Entry</TableCell>
              <TableCell>Major</TableCell>
              <TableCell>Image</TableCell>
              <TableCell>Source</TableCell>
              <TableCell />
            </TableRow>
          </TableHead>
          <TableBody>
            {catalog.entries.map((e) => (
              <TableRow key={`${e.kind}/${e.major}/${e.name ?? ""}`}>
                <TableCell>{e.name ?? "base image"}</TableCell>
                <TableCell>{e.major}</TableCell>
                <TableCell sx={monoSx}>{e.image}</TableCell>
                <TableCell>
                  <Chip
                    size="small"
                    variant="outlined"
                    color={e.source === "operator" ? "primary" : "default"}
                    label={e.source === "operator" ? "Operator" : "Fetched"}
                  />
                </TableCell>
                <TableCell align="right">
                  {e.source === "operator" && (
                    <OutlinedActionButton
                      safety="dangerous"
                      size="small"
                      onClick={() => setRemoving(e)}
                    >
                      Remove
                    </OutlinedActionButton>
                  )}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </TableContainer>
      {adding && <AddEntryDialog onDone={done} onClose={() => setAdding(false)} />}
      {removing && (
        <RemoveEntryDialog entry={removing} onDone={done} onClose={() => setRemoving(null)} />
      )}
    </Box>
  );
}

