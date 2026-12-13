import type {
  AppPriority,
  AppStatus,
  CheckResult,
  HostCheck,
  DeploymentPriority,
  GateState,
} from "./types";

type ChipColor = "success" | "warning" | "error" | "default" | "info";

export function statusColor(status: AppStatus): ChipColor {
  switch (status) {
    case "running":
      return "success";
    case "degraded":
      return "warning";
    case "faulted":
      return "error";
    case "installing":
    case "operating":
      return "info";
    case "awaiting_params":
      return "warning";
    case "not_installed":
    case "uninstalling":
      return "default";
  }
}

/** Whether an app in `status` is not installed, whether or not it awaits a
 *  parameter. */
export function isNotInstalled(status: AppStatus | undefined): boolean {
  return status === "not_installed" || status === "awaiting_params";
}

export function statusLabel(
  status: AppStatus,
  actionName?: string,
  gate?: string,
): string {
  if (status === "installing") return "installing\u2026";
  if (status === "operating" && gate) return `operating: gate ${gate}`;
  if (status === "operating" && actionName) return `operating: ${actionName}`;
  return status.replace("_", " ");
}

// spec: UI#priority
// Raised and lowered standing read differently: a raised app is one an operator
// has deliberately protected, a lowered one is the first to give way.
export function appPriorityColor(priority: AppPriority): ChipColor {
  switch (priority) {
    case "high":
      return "success";
    case "low":
      return "warning";
    case "normal":
      return "default";
  }
}

// spec: UI#priority
// The same scale as the app chip, so a raised level reads the same in both
// places.
export function deploymentPriorityColor(priority: DeploymentPriority): ChipColor {
  switch (priority) {
    case "critical":
    case "elevated":
      return "success";
    case "low":
      return "warning";
    case "normal":
      return "default";
  }
}

export function gateStateColor(state: GateState): ChipColor {
  switch (state) {
    case "satisfied":
      return "success";
    case "running":
      return "info";
    case "unsatisfied":
    case "paused":
      return "warning";
    case "undetermined":
      return "default";
  }
}

// spec: UI#operator-capabilities
export function checkResultColor(result: CheckResult): ChipColor {
  switch (result) {
    case "passed":
      return "success";
    case "warning":
      return "warning";
    case "failed":
    case "broken":
      return "error";
    case "skipped":
      return "default";
  }
}

const URGENCY: Record<CheckResult, number> = {
  skipped: 0,
  passed: 1,
  warning: 2,
  broken: 3,
  failed: 4,
};

// spec: UI#operator-capabilities
// A check graded across instances has no result of its own; Canopy grades it
// by its most urgent instance not skipped, skipped when every one is, and
// passed when it has none.
export function checkResult(check: HostCheck): CheckResult | null {
  if (check.result) return check.result;
  if (!check.instances) return null;
  const results = Object.values(check.instances).map((i) => i.result);
  if (results.length === 0) return "passed";
  const counted = results.filter((r) => r !== "skipped");
  if (counted.length === 0) return "skipped";
  return counted.reduce((a, b) => (URGENCY[b] > URGENCY[a] ? b : a));
}
