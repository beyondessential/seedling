import { Box, Chip, TextField, Typography } from "@mui/material";
import { useState } from "react";
import { useOiAction } from "../../hooks/useOiAction";
import { formatQuantity, parseQuantity } from "../../lib/quantity";
import type { PostgresBudget as Budget } from "../../lib/types";
import { OutlinedActionButton } from "../ActionButton";
import { ActionDialog } from "../ActionDialog";
import { OiErrorAlert } from "../OiErrorAlert";

const memoryText = (bytes: number) => formatQuantity(BigInt(bytes));

interface BudgetFields {
  memory: string;
  processors: string;
}

/** The request a budget form makes, or why it cannot be made. A blank field
 *  is left out, which leaves that part of the budget as it was. */
function budgetRequest(fields: BudgetFields): { memory?: number; processors?: number } | string {
  const request: { memory?: number; processors?: number } = {};
  if (fields.memory.trim() !== "") {
    const parsed = parseQuantity(fields.memory.trim());
    if (!("amount" in parsed)) return parsed.problem;
    if (parsed.amount <= 0n) return "Memory must be greater than 0";
    request.memory = Number(parsed.amount);
  }
  if (fields.processors.trim() !== "") {
    const n = Number(fields.processors.trim());
    if (!Number.isInteger(n) || n <= 0) return "Processors must be a whole number greater than 0";
    request.processors = n;
  }
  if (request.memory === undefined && request.processors === undefined) {
    return "Give a memory or a processor count";
  }
  return request;
}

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
  const request = budgetRequest(fields);
  const problem = typeof request === "string" ? request : null;

  const submit = async () => {
    if (typeof request === "string") return;
    if ((await execute("/postgres/budget/set", request)) === null) return;
    onDone();
  };

  return (
    <ActionDialog
      title="Set the Postgres budget"
      submitLabel="Set budget"
      safety="write"
      canSubmit={problem === null}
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
        helperText="A quantity, such as 4Gi. Leave blank to keep it as it is."
      />
      <TextField
        label="Processors"
        size="small"
        value={fields.processors}
        onChange={(e) => setFields({ ...fields, processors: e.target.value })}
        placeholder={`${budget.processors}`}
        helperText="Leave blank to keep it as it is."
        error={fields.processors.trim() !== "" && problem !== null && problem.startsWith("Processors")}
      />
      {problem !== null && (fields.memory.trim() !== "" || fields.processors.trim() !== "") && (
        <Typography variant="body2" color="error">
          {problem}
        </Typography>
      )}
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
