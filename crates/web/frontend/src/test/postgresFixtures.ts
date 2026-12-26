import type { PostgresCluster, PostgresDatabase, PostgresHeldDatabase } from "../lib/types";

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

export const held = (extra: Partial<PostgresHeldDatabase> = {}): PostgresHeldDatabase => ({
  id: "6f0d8e4a-1c2b-4f6e-9a3d-000000000001",
  cluster: "main",
  app: "clinic",
  database: "main",
  dbname: "clinic_main_held_1",
  reason: "Unmapped",
  held_at: new Date(Date.now() - 62 * 24 * 3600 * 1000).toISOString(),
  ...extra,
});
