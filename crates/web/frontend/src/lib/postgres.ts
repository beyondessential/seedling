import type {
  PostgresAwaitingRestart,
  PostgresCluster,
  PostgresDatabase,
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
  if (what === null || (what.settings.length === 0 && what.extensions.length === 0)) {
    return { known: true, waiting: false };
  }
  return { known: true, waiting: true, what };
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
