import { Checkbox, FormControlLabel, MenuItem, TextField } from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import type { PostgresCluster, PostgresPriority } from "../../lib/types";
import { ActionDialog } from "../ActionDialog";

const PRIORITIES: PostgresPriority[] = ["high", "normal", "low"];

/** The weight typed, or null where it is not a number above 0. A blank field
 *  is `undefined`: nothing was asked for. */
function parseWeight(text: string): number | null | undefined {
  if (text.trim() === "") return undefined;
  const n = Number(text.trim());
  return Number.isFinite(n) && n > 0 ? n : null;
}

function PriorityField({
  value,
  onChange,
}: {
  value: PostgresPriority;
  onChange: (p: PostgresPriority) => void;
}) {
  return (
    <TextField
      select
      label="Priority"
      size="small"
      value={value}
      onChange={(e) => onChange(e.target.value as PostgresPriority)}
    >
      {PRIORITIES.map((p) => (
        <MenuItem key={p} value={p}>
          {p}
        </MenuItem>
      ))}
    </TextField>
  );
}

// spec: UI#postgres
export function CreateClusterDialog({
  onDone,
  onClose,
}: {
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const [name, setName] = useState("");
  const [major, setMajor] = useState("");
  const [baseImage, setBaseImage] = useState("");
  const [weight, setWeight] = useState("");
  const [priority, setPriority] = useState<PostgresPriority>("high");

  const parsedWeight = parseWeight(weight);
  const majorNumber = major.trim() === "" ? undefined : Number(major.trim());
  const majorBad = majorNumber !== undefined && !(Number.isInteger(majorNumber) && majorNumber >= 18);
  const canSubmit = name.trim() !== "" && !majorBad && parsedWeight !== null;

  const submit = async () => {
    const params: Record<string, unknown> = { name: name.trim(), priority };
    if (majorNumber !== undefined) params.major = majorNumber;
    if (baseImage.trim() !== "") params.base_image = baseImage.trim();
    if (parsedWeight !== undefined) params.budget_weight = parsedWeight;
    if ((await execute("/postgres/clusters/create", params)) === null) return;
    onDone();
  };

  return (
    <ActionDialog
      title="New cluster"
      submitLabel="Create"
      safety="write"
      canSubmit={canSubmit}
      loading={loading}
      error={error}
      onSubmit={submit}
      onClose={onClose}
    >
      <TextField
        label="Name"
        size="small"
        autoFocus
        value={name}
        onChange={(e) => setName(e.target.value)}
      />
      <TextField
        label="Major version"
        size="small"
        value={major}
        onChange={(e) => setMajor(e.target.value)}
        error={majorBad}
        helperText={
          majorBad ? "A whole number, 18 or later" : "Blank takes the latest the host catalog lists."
        }
      />
      <TextField
        label="Base image"
        size="small"
        value={baseImage}
        onChange={(e) => setBaseImage(e.target.value)}
        helperText="Blank takes the host catalog's image for the major version."
      />
      <TextField
        label="Budget weight"
        size="small"
        value={weight}
        onChange={(e) => setWeight(e.target.value)}
        error={parsedWeight === null}
        helperText={parsedWeight === null ? "A number greater than 0" : "Blank takes 1."}
      />
      <PriorityField value={priority} onChange={setPriority} />
    </ActionDialog>
  );
}

// spec: UI#postgres
export function EditClusterDialog({
  cluster,
  onDone,
  onClose,
}: {
  cluster: PostgresCluster;
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const [baseImage, setBaseImage] = useState(cluster.base_image);
  const [useCatalog, setUseCatalog] = useState(false);
  const [weight, setWeight] = useState(`${cluster.budget_weight}`);
  const [priority, setPriority] = useState<PostgresPriority>(cluster.priority);

  const parsedWeight = parseWeight(weight);
  const weightChanged = parsedWeight !== undefined && parsedWeight !== cluster.budget_weight;
  const imageChanged = useCatalog || baseImage.trim() !== cluster.base_image;
  const priorityChanged = priority !== cluster.priority;
  const changed = weightChanged || imageChanged || priorityChanged;
  const canSubmit = changed && parsedWeight !== null && (useCatalog || baseImage.trim() !== "");

  // Only what changed is sent: a member left out keeps its value.
  const submit = async () => {
    const params: Record<string, unknown> = { name: cluster.name };
    if (imageChanged) params.base_image = useCatalog ? null : baseImage.trim();
    if (weightChanged) params.budget_weight = parsedWeight;
    if (priorityChanged) params.priority = priority;
    if ((await execute("/postgres/clusters/update", params)) === null) return;
    onDone();
  };

  return (
    <ActionDialog
      title={`Edit ${cluster.name}`}
      submitLabel="Save"
      safety="write"
      canSubmit={canSubmit}
      loading={loading}
      error={error}
      onSubmit={submit}
      onClose={onClose}
    >
      <TextField
        label="Base image"
        size="small"
        value={useCatalog ? "" : baseImage}
        disabled={useCatalog}
        onChange={(e) => setBaseImage(e.target.value)}
      />
      <FormControlLabel
        control={<Checkbox checked={useCatalog} onChange={(e) => setUseCatalog(e.target.checked)} />}
        label="Use the host catalog's current image"
      />
      <TextField
        label="Budget weight"
        size="small"
        value={weight}
        onChange={(e) => setWeight(e.target.value)}
        error={parsedWeight === null}
        helperText={parsedWeight === null ? "A number greater than 0" : undefined}
      />
      <PriorityField value={priority} onChange={setPriority} />
    </ActionDialog>
  );
}
