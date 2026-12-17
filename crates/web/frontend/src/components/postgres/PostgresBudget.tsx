import { Box, Chip, TextField, Typography } from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import { budgetForm, type BudgetFields } from "../../lib/postgres";
import { formatQuantity } from "../../lib/quantity";
import type { PostgresBudget as Budget } from "../../lib/types";
import { OutlinedActionButton } from "../ActionButton";
import { ActionDialog } from "../ActionDialog";
import { OiErrorAlert } from "../OiErrorAlert";

const memoryText = (bytes: number) => formatQuantity(BigInt(bytes));

function SetBudgetDialog({
  budget,
  onDone,
  onClose,
}: {
  budget: Budget;
  onDone: () => void;
  onClose: () => void;
}) {
  const { execute, loading, error } = useOiAction();
  const [fields, setFields] = useState<BudgetFields>({ memory: "", processors: "" });
  const { request, problems, given } = budgetForm(fields);
  const canSubmit = given && problems.memory === undefined && problems.processors === undefined;

  const submit = async () => {
    if (!canSubmit) return;
    if ((await execute("/postgres/budget/set", request)) === null) return;
    onDone();
  };

  return (
    <ActionDialog
      title="Set the Postgres budget"
      submitLabel="Set budget"
      safety="write"
      canSubmit={canSubmit}
      loading={loading}
      error={error}
      onSubmit={submit}
      onClose={onClose}
    >
      <TextField
        label="Memory"
        size="small"
        value={fields.memory}
        onChange={(e) => setFields({ ...fields, memory: e.target.value })}
        placeholder={memoryText(budget.memory)}
        error={problems.memory !== undefined}
        helperText={problems.memory ?? "A quantity, such as 4Gi. Leave blank to keep it as it is."}
      />
      <TextField
        label="Processors"
        size="small"
        value={fields.processors}
        onChange={(e) => setFields({ ...fields, processors: e.target.value })}
        placeholder={`${budget.processors}`}
        error={problems.processors !== undefined}
        helperText={problems.processors ?? "Leave blank to keep it as it is."}
      />
    </ActionDialog>
  );
}

/** The host's Postgres budget and whether an operator has set it. */
// spec: UI#postgres
export function PostgresBudget({ budget, onChanged }: { budget: Budget; onChanged: () => void }) {
  const [setting, setSetting] = useState(false);
  const { execute, loading, error } = useOiAction();
  const done = () => {
    setSetting(false);
    onChanged();
  };
  const clear = async () => {
    if ((await execute("/postgres/budget/set", { memory: null, processors: null })) === null) {
      return;
    }
    onChanged();
  };
  return (
    <Box sx={{ display: "flex", alignItems: "center", gap: 1.5, flexWrap: "wrap" }}>
      <Typography variant="body2" sx={{ color: "text.secondary" }}>
        Budget
      </Typography>
      <Typography sx={{ fontFamily: "monospace" }}>
        {memoryText(budget.memory)} memory, {budget.processors}{" "}
        {budget.processors === 1 ? "processor" : "processors"}
      </Typography>
      {budget.set ? (
        <Chip size="small" label="set by an operator" color="primary" variant="outlined" />
      ) : (
        <Chip size="small" label="default" variant="outlined" />
      )}
      <Box sx={{ flexGrow: 1 }} />
      <OutlinedActionButton safety="write" size="small" onClick={() => setSetting(true)}>
        Set budget
      </OutlinedActionButton>
      {budget.set && (
        <OutlinedActionButton safety="write" size="small" disabled={loading} onClick={clear}>
          Clear budget
        </OutlinedActionButton>
      )}
      {setting && <SetBudgetDialog budget={budget} onDone={done} onClose={() => setSetting(false)} />}
      {error && (
        <Box sx={{ flexBasis: "100%" }}>
          <OiErrorAlert error={error} />
        </Box>
      )}
    </Box>
  );
}
