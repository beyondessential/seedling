import { parseQuantity } from "./quantity";
import type {
  PostgresAwaitingRestart,
  PostgresCluster,
  PostgresDatabase,
  PostgresHeldDatabase,
  SeedlingEvent,
} from "./types";

/** Whether `ev` is one of the Postgres events. Every one changes something a
 *  Postgres read shows: a cluster's state, weight or connections, the
 *  databases mapped to it, the budget that shares them out, or the catalog
 *  that decides which clusters are behind. */
// spec: UI#postgres
export function isPostgresEvent(ev: SeedlingEvent): boolean {
  return ev.type.startsWith("Postgres");
}

/** The cluster listing's databases mapped to `cluster`, in listed order. */
export function clusterDatabases(
  databases: PostgresDatabase[],
  cluster: string,
): PostgresDatabase[] {
  return databases.filter((d) => d.cluster === cluster);
}

/** The databases held on `cluster`, in listed order. */
export function clusterHeld(held: PostgresHeldDatabase[], cluster: string): PostgresHeldDatabase[] {
  return held.filter((h) => h.cluster === cluster);
}

/** The held databases that restore into `database`, those held latest first.
 *  A database restores only into one of its own app and name. */
export function restorable(
  held: PostgresHeldDatabase[],
  database: PostgresDatabase,
): PostgresHeldDatabase[] {
  return held
    .filter((h) => h.app === database.app && h.database === database.database)
    .sort((a, b) => Date.parse(b.held_at) - Date.parse(a.held_at));
}

/** What deleting a cluster does to the databases held on it, as a sentence to
 *  follow the deletion's own consequence, or null where it holds none. */
// spec: UI#postgres
export function heldLostWith(cluster: PostgresCluster): string | null {
  const n = cluster.held_databases;
  if (n === 0) return null;
  if (n === 1) return "It has 1 held database, which can no longer be restored on its own.";
  return `It has ${n} held databases, which can no longer be restored one by one.`;
}

/** Whether deleting `cluster` takes its mappings with it: databases are mapped
 *  to it, and it is known not to be running, so they cannot be unmapped
 *  first. */
// spec: UI#postgres
export function deletesWithMappings(cluster: PostgresCluster): boolean {
  return cluster.databases > 0 && ["starting", "stopped", "failed"].includes(cluster.state);
}

/** The databases mapped to no cluster. */
// spec: UI#postgres
export function unmappedDatabases(databases: PostgresDatabase[]): PostgresDatabase[] {
  return databases.filter((d) => d.cluster === null);
}

/** What the listings are still waiting on, as text that changes whenever any
 *  of it does, or null where nothing is waiting: no cluster is starting, and
 *  every database mapped to a cluster is ready. Readiness and cluster state
 *  have no event of their own, so the view reads again on a timer until this
 *  is null, and starts that timer afresh whenever the text changes, which is
 *  whenever something has moved.
 *
 *  A reason a database is not ready can stand for as long as the view is
 *  open, so the text is what tells progress from a wait that is getting
 *  nowhere, rather than the wait itself ending. */
export function unsettledSignature(
  clusters: PostgresCluster[],
  databases: PostgresDatabase[],
): string | null {
  const waiting = [
    ...clusters.filter((c) => c.state === "starting").map((c) => `cluster ${c.name}`),
    ...databases
      .filter((d) => d.cluster !== null && !d.ready)
      .map((d) => `database ${d.app}/${d.database}: ${d.not_ready ?? ""}`),
  ];
  return waiting.length === 0 ? null : waiting.join("\n");
}

/** What waits for a cluster's restart. `known` is false where the runtime
 *  cannot tell, which must not read as nothing waiting. */
export type AwaitingRestart =
  | { known: false }
  | { known: true; waiting: false }
  | { known: true; waiting: true; what: PostgresAwaitingRestart };

export function awaitingRestart(cluster: PostgresCluster): AwaitingRestart {
  if (!cluster.awaiting_restart_known) return { known: false };
  const what = cluster.awaiting_restart;
  if (what === null) return { known: true, waiting: false };
  if (what.settings.length > 0 || what.extensions.length > 0 || what.shared_memory === true) {
    return { known: true, waiting: true, what };
  }
  // Nothing is known to wait, and an unread shared memory limit is not a
  // limit that matches, so it is not nothing waiting either.
  if (what.shared_memory === null) return { known: false };
  return { known: true, waiting: false };
}

/** The listing's `behind`, kept apart from the case where it cannot be told. */
export type Behind = { known: false } | { known: true; by: string | null };

export function behind(cluster: PostgresCluster): Behind {
  if (!cluster.behind_known) return { known: false };
  return { known: true, by: cluster.behind };
}

/** A cluster's version as shown: the running version, else its major. */
export function versionText(cluster: PostgresCluster): string {
  return cluster.version ?? `${cluster.major}`;
}

/** A cluster's connections as shown: how many it holds of what it can
 *  sustain, and the minimum its databases promise. Connections the runtime
 *  has no tuning for read as unknown, never as none. */
export function connectionsText(cluster: PostgresCluster): string {
  const c = cluster.connections;
  if (c === null) return "—";
  return `${c.count} of ${c.capacity} (minimum ${c.minimum})`;
}

/** The lines of a field, trimmed, with the blank ones dropped. */
export function textLines(text: string): string[] {
  return text
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l !== "");
}

/** `NAME=value` lines as the map a catalog entry takes, or the line that is
 *  not one. A blank line is skipped. */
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

/** The budget weight a field asks for: a number above 0, `null` where what
 *  was typed is not one, or `undefined` where the field is blank and the
 *  weight is to be left as it is. */
export function parseWeight(text: string): number | null | undefined {
  if (text.trim() === "") return undefined;
  const n = Number(text.trim());
  return Number.isFinite(n) && n > 0 ? n : null;
}

/** The fields of the budget form, as typed. */
export interface BudgetFields {
  memory: string;
  processors: string;
}

/** What a budget form makes of its fields: the request they ask for, as far
 *  as they are valid, why a field cannot be sent, under the field it belongs
 *  to, and whether any field was given at all. A blank field is left out of
 *  the request, which leaves that part of the budget as it was, so a form
 *  with both blank asks for nothing and is not sent. */
export interface BudgetForm {
  request: { memory?: number; processors?: number };
  problems: { memory?: string; processors?: string };
  given: boolean;
}

export function budgetForm(fields: BudgetFields): BudgetForm {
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
