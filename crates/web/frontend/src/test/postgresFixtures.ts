import type { PostgresCluster, PostgresDatabase } from "../lib/types";

export const cluster = (extra: Partial<PostgresCluster> = {}): PostgresCluster => ({
  name: "main",
  key: "_postgres/main",
  major: 18,
  version: "18.3",
  base_image: "ghcr.io/example/postgresql:18",
  behind: null,
  behind_known: true,
  state: "running",
  budget_weight: 1,
  priority: "high",
  overrides: {},
  connections: { capacity: 300, count: 120, minimum: 1 },
  awaiting_restart: null,
  awaiting_restart_known: true,
  extensions: [],
  databases: 0,
  held_databases: 0,
  backup: { running: null, last_run: null, last_success: null, retry_after: null },
  ...extra,
});

export const database = (extra: Partial<PostgresDatabase> = {}): PostgresDatabase => ({
  app: "clinic",
  database: "main",
  declared: true,
  cluster: "main",
  dbname: "clinic_main",
  roles: [],
  extensions: [],
  min_major: 18,
  ready: true,
  not_ready: null,
  ...extra,
});
