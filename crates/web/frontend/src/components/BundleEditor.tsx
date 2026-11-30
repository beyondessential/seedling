import AddIcon from "@mui/icons-material/Add";
import DeleteIcon from "@mui/icons-material/DeleteOutlineOutlined";
import EditIcon from "@mui/icons-material/DriveFileRenameOutline";
import UploadFileIcon from "@mui/icons-material/UploadFile";
import {
  Alert,
  Box,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  IconButton,
  List,
  ListItemButton,
  ListItemText,
  Paper,
  TextField,
  Tooltip,
} from "@mui/material";
import { useRef, useState } from "react";
import {
  type BundleFile,
  fileOf,
  isText,
  normalisePath,
  pathProblem,
} from "../lib/bundle";
import { ScriptEditor } from "./ScriptEditor";

/** A path being chosen: for a new empty file, a file loaded from the
 *  operator's computer, or a rename. */
type PathRequest =
  | { kind: "add" }
  | { kind: "load"; bytes: Uint8Array }
  | { kind: "rename"; from: string };

function PathDialog({
  request,
  initial,
  others,
  onCancel,
  onDone,
}: {
  request: PathRequest;
  initial: string;
  others: string[];
  onCancel: () => void;
  onDone: (path: string) => void;
}) {
  const [raw, setRaw] = useState(initial);
  const problem = raw === "" ? null : pathProblem(raw, others);
  const done = () => {
    const normalised = normalisePath(raw);
    if (problem || raw === "" || "error" in normalised) return;
    onDone(normalised.path);
  };
  return (
    <Dialog open onClose={onCancel} maxWidth="sm" fullWidth>
      <DialogTitle>{request.kind === "rename" ? "Rename file" : "Add file"}</DialogTitle>
      <DialogContent>
        <TextField
          label="Path"
          size="small"
          fullWidth
          autoFocus
          value={raw}
          onChange={(e) => setRaw(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && done()}
          error={problem !== null}
          helperText={problem ?? " "}
          sx={{ mt: 1 }}
          slotProps={{ htmlInput: { style: { fontFamily: "monospace" } } }}
        />
      </DialogContent>
      <DialogActions>
        <Button onClick={onCancel}>Cancel</Button>
        <Button onClick={done} disabled={raw === "" || problem !== null}>
          {request.kind === "rename" ? "Rename" : "Add"}
        </Button>
      </DialogActions>
    </Dialog>
  );
}

/** Edit every file of a definition bundle. */
// spec: UI#bundle-editor
export function BundleEditor({
  files,
  onChange,
  minHeight = "60vh",
}: {
  files: BundleFile[];
  onChange: (files: BundleFile[]) => void;
  minHeight?: string;
}) {
  const [selected, setSelected] = useState<string | null>(files[0]?.path ?? null);
  const [request, setRequest] = useState<{ request: PathRequest; initial: string } | null>(
    null,
  );
  const fileInputRef = useRef<HTMLInputElement>(null);

  const current = files.find((f) => f.path === selected) ?? files[0] ?? null;
  const sorted = [...files].sort((a, b) => a.path.localeCompare(b.path));

  const replace = (path: string, next: BundleFile | null) =>
    onChange(files.flatMap((f) => (f.path === path ? (next ? [next] : []) : [f])));

  const finish = (path: string) => {
    if (!request) return;
    const r = request.request;
    if (r.kind === "add") onChange([...files, { path, text: "" }]);
    if (r.kind === "load") onChange([...files, fileOf(path, r.bytes)]);
    if (r.kind === "rename") {
      const from = files.find((f) => f.path === r.from);
      if (from) replace(r.from, { ...from, path });
    }
    setSelected(path);
    setRequest(null);
  };

  const load = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    const bytes = new Uint8Array(await file.arrayBuffer());
    setRequest({ request: { kind: "load", bytes }, initial: file.name });
  };

  const actions = current && (
    <>
      <Tooltip title="Rename">
        <IconButton
          size="small"
          aria-label={`Rename ${current.path}`}
          onClick={() =>
            setRequest({ request: { kind: "rename", from: current.path }, initial: current.path })
          }
        >
          <EditIcon fontSize="small" />
        </IconButton>
      </Tooltip>
      <Tooltip title="Delete">
        <IconButton
          size="small"
          aria-label={`Delete ${current.path}`}
          onClick={() => replace(current.path, null)}
        >
          <DeleteIcon fontSize="small" />
        </IconButton>
      </Tooltip>
    </>
  );

  return (
    <Box sx={{ display: "flex", gap: 2, alignItems: "flex-start" }}>
      <Box sx={{ width: 240, flexShrink: 0 }}>
        <Box sx={{ display: "flex", gap: 0.5, mb: 0.5 }}>
          <Button
            size="small"
            startIcon={<AddIcon fontSize="small" />}
            onClick={() => setRequest({ request: { kind: "add" }, initial: "" })}
          >
            New file
          </Button>
          <Button
            size="small"
            startIcon={<UploadFileIcon fontSize="small" />}
            onClick={() => fileInputRef.current?.click()}
          >
            Upload file
          </Button>
          <input
            ref={fileInputRef}
            type="file"
            aria-label="Upload a file into the bundle"
            style={{ display: "none" }}
            onChange={load}
          />
        </Box>
        <Paper variant="outlined">
          <List dense disablePadding aria-label="Bundle files">
            {sorted.map((f) => (
              <ListItemButton
                key={f.path}
                selected={f.path === current?.path}
                onClick={() => setSelected(f.path)}
              >
                <ListItemText
                  primary={f.path}
                  slotProps={{
                    primary: {
                      sx: { fontFamily: "monospace", fontSize: 13, wordBreak: "break-all" },
                    },
                  }}
                />
              </ListItemButton>
            ))}
          </List>
        </Paper>
      </Box>
      <Box sx={{ flex: 1, minWidth: 0 }}>
        {current &&
          (isText(current) ? (
            <ScriptEditor
              key={current.path}
              label={current.path}
              actions={actions}
              value={current.text}
              onChange={(text) => replace(current.path, { path: current.path, text })}
              minHeight={minHeight}
            />
          ) : (
            <Box>
              <Box sx={{ display: "flex", alignItems: "center", mb: 0.5, gap: 1 }}>
                <Box component="span" sx={{ fontFamily: "monospace", fontSize: 12 }}>
                  {current.path}
                </Box>
                <Box sx={{ flexGrow: 1 }} />
                {actions}
              </Box>
              <Alert severity="info">This file isn&apos;t UTF-8 text, so it can&apos;t be edited.</Alert>
            </Box>
          ))}
      </Box>
      {request && (
        <PathDialog
          request={request.request}
          initial={request.initial}
          others={files
            .map((f) => f.path)
            .filter((p) => request.request.kind !== "rename" || p !== request.request.from)}
          onCancel={() => setRequest(null)}
          onDone={finish}
        />
      )}
    </Box>
  );
}
