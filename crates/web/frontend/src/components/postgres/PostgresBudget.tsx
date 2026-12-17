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

/** What a budget form makes of its fields: the request they ask for, as far
 *  as they are valid, why a field cannot be sent, under the field it belongs
 *  to, and whether any field was given at all. A blank field is left out of
 *  the request, which leaves that part of the budget as it was, so a form
 *  with both blank asks for nothing and is not sent. */
interface BudgetForm {
  request: { memory?: number; processors?: number };
  problems: { memory?: string; processors?: string };
  given: boolean;
}

function budgetForm(fields: BudgetFields): BudgetForm {
  const request: BudgetForm["request"] = {};
  const problems: BudgetForm["problems"] = {};
  const memory = fields.memory.trim();
  const processors = fields.processors.trim();
  if (memory !== "") {
    const parsed = parseQuantity(memory);
    if (!("amount" in parsed)) problems.memory = parsed.problem;
    else if (parsed.amount <= 0n) problems.memory = "Must be greater than 0";
    else request.memory = Number(parsed.amount);
  }
  if (processors !== "") {
    const n = Number(processors);
    if (!Number.isInteger(n) || n <= 0) {
      problems.processors = "Must be a whole number greater than 0";
    } else {
      request.processors = n;
    }
  }
  return { request, problems, given: memory !== "" || processors !== "" };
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
