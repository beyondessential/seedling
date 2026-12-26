import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { afterEach, describe, expect, it, vi } from "vitest";
import { SafetyModeProvider } from "../components/SafetyModeProvider";
import { SessionContext } from "../components/SessionProvider";
import type {
  PostgresBudget,
  PostgresCatalog,
  PostgresDatabase,
  PostgresHeldDatabase,
  SeedlingEvent,
} from "../lib/types";
import { cluster, database, held } from "../test/postgresFixtures";
import { makeFakeClient, renderWithSession, type Fixture } from "../test/harness";
import Postgres from "./Postgres";

const GIB = 1024 ** 3;

const main = cluster({
  name: "main",
  version: "18.3",
  behind: "18.4",
  databases: 2,
  backup: {
    running: null,
    last_run: null,
    last_success: new Date(Date.now() - 2 * 3600 * 1000).toISOString(),
    retry_after: null,
  },
});

const analytics = cluster({
  name: "analytics",
  version: "18.4",
  budget_weight: 0.5,
  connections: { capacity: 150, count: 40, minimum: 2 },
  awaiting_restart: { settings: ["shared_buffers"], extensions: ["vector"], shared_memory: true },
  overrides: { work_mem: "64MB" },
  extensions: ["vector"],
  databases: 1,
});

const databases: PostgresDatabase[] = [
  database({ app: "clinic-central", database: "main", dbname: "clinic_central_main" }),
  database({
    app: "clinic-reports",
    database: "main",
    dbname: "clinic_reports_main",
    ready: false,
    not_ready: "extension vector unavailable",
  }),
  database({
    app: "warehouse",
    database: "events",
    dbname: "warehouse_events",
    cluster: "analytics",
  }),
  database({
    app: "sync-hub",
    database: "main",
    dbname: "sync_hub_main",
    cluster: null,
    min_major: 18,
    extensions: ["pg_trgm"],
  }),
];

const budget: PostgresBudget = {
  memory: 8 * GIB,
  processors: 4,
  default_memory: 6 * GIB,
  default_processors: 4,
  set: true,
};

const catalog: PostgresCatalog = {
  fetched_at: new Date(Date.now() - 3600 * 1000).toISOString(),
  entries: [
    {
      kind: "extension",
      major: 18,
      name: "vector",
      image: "ghcr.io/cloudnative-pg/pgvector",
      library_dirs: [],
      env: {},
      source: "fetched",
      replaces: null,
    },
    {
      kind: "extension",
      major: 18,
      name: "postgis",
      image: "registry.example.invalid/postgis",
      library_dirs: ["lib"],
      env: {},
      source: "operator",
      replaces: "ghcr.io/cloudnative-pg/postgis-extension",
    },
  ],
};

function fixtures(extra: Record<string, Fixture> = {}): Record<string, Fixture> {
  return {
    "/postgres/clusters/list": [main, analytics],
    "/postgres/budget/get": budget,
    "/postgres/databases/list": databases,
    "/postgres/held/list": [],
    "/postgres/catalog/list": catalog,
    ...extra,
  };
}

const row = (name: string) => within(document.querySelector(`[data-cluster="${name}"]`)! as HTMLElement);
const section = (name: string) =>
  within(document.querySelector(`[data-cluster-section="${name}"]`)! as HTMLElement);
const dialog = () => within(screen.getByRole("dialog"));
const button = (scope: ReturnType<typeof within>, name: string) =>
  scope.getByRole("button", { name }) as HTMLButtonElement;
const buttons = (scope: ReturnType<typeof within>, name: string) =>
  scope.getAllByRole("button", { name }) as HTMLButtonElement[];

const loaded = () => screen.findByText("analytics", { selector: "td" });

function calls(request: { mock: { calls: unknown[][] } }, method: string) {
  return request.mock.calls.filter(([m]) => m === method);
}

describe("Postgres view", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  // spec: UI#postgres
  it("lists each cluster with its version, state, weight, connections and last backup", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures() });
    await loaded();
    const first = row("main");
    expect(first.getByText("18.3")).toBeTruthy();
    expect(first.getByText("behind 18.4")).toBeTruthy();
    expect(first.getByText("running")).toBeTruthy();
    expect(first.getByText("1")).toBeTruthy();
    expect(first.getByText("120 of 300 (minimum 1)")).toBeTruthy();
    expect(first.getByText("2h ago")).toBeTruthy();
    expect(first.queryByText("awaiting restart")).toBeNull();

    const second = row("analytics");
    expect(second.getByText("0.5")).toBeTruthy();
    expect(second.getByText("40 of 150 (minimum 2)")).toBeTruthy();
    expect(second.getByText("awaiting restart")).toBeTruthy();
    expect(second.queryByText(/behind/)).toBeNull();
    // A cluster with no successful backup shows none.
    expect(second.getByText("—")).toBeTruthy();
  });

  // spec: UI#postgres
  it("names what a cluster awaits a restart for, its shared memory included", async () => {
    const waiting = cluster({
      name: "main",
      awaiting_restart: { settings: [], extensions: [], shared_memory: true },
    });
    renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/clusters/list": [analytics, waiting] }),
    });
    await loaded();
    expect(row("main").getByLabelText("shared memory").textContent).toBe("awaiting restart");
    expect(
      row("analytics").getByLabelText("setting shared_buffers, extension vector, shared memory"),
    ).toBeTruthy();
  });

  // spec: UI#postgres
  it("shows a cluster whose shared memory limit could not be read as unknown", async () => {
    const unread = cluster({
      name: "unread",
      awaiting_restart: { settings: [], extensions: [], shared_memory: null },
    });
    renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/clusters/list": [unread] }),
    });
    await screen.findByText("unread", { selector: "td" });
    const r = row("unread");
    expect(r.getByText("restart: unknown")).toBeTruthy();
    expect(r.queryByText("awaiting restart")).toBeNull();
  });

  // spec: UI#postgres
  it("shows a cluster the runtime cannot judge as unknown, not as up to date", async () => {
    const unsure = cluster({
      name: "odd",
      behind_known: false,
      awaiting_restart_known: false,
      version: null,
      connections: null,
    });
    renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/clusters/list": [unsure] }),
    });
    await screen.findByText("odd", { selector: "td" });
    const r = row("odd");
    expect(r.getByText("behind: unknown")).toBeTruthy();
    expect(r.getByText("restart: unknown")).toBeTruthy();
    expect(r.getByText("18")).toBeTruthy();
  });

  // spec: UI#postgres
  it("lists the databases under their cluster with readiness and the reason, and unmapped ones apart", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures() });
    await loaded();
    const under = section("main");
    expect(under.getByText("clinic-central")).toBeTruthy();
    expect(under.getByText("clinic_central_main")).toBeTruthy();
    expect(under.getByText("Ready")).toBeTruthy();
    expect(under.getByText("extension vector unavailable")).toBeTruthy();
    expect(under.queryByText("warehouse")).toBeNull();
    expect(section("analytics").getByText("warehouse")).toBeTruthy();

    const unmapped = screen.getByText("Unmapped databases").parentElement!;
    expect(within(unmapped).getByText("sync-hub")).toBeTruthy();
    expect(within(unmapped).getByText("pg_trgm")).toBeTruthy();
    expect(within(unmapped).queryByText("clinic-central")).toBeNull();
  });

  // spec: UI#postgres
  it("shows the budget and whether an operator set it", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures() });
    expect(await screen.findByText("8Gi memory, 4 processors")).toBeTruthy();
    expect(screen.getByText("set by an operator")).toBeTruthy();
  });

  // spec: UI#postgres
  it("shows a default budget as the default, with nothing to clear", async () => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/budget/get": { ...budget, set: false } }),
    });
    expect(await screen.findByText("default")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Clear budget" })).toBeNull();
  });

  // spec: UI#postgres
  it("shows the catalog with its fetch time, and marks the operator's entries", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures() });
    await loaded();
    expect(screen.getByText("fetched 1h ago")).toBeTruthy();
    const vector = screen.getByText("vector", { selector: "td" }).closest("tr")!;
    expect(within(vector).getByText("Fetched")).toBeTruthy();
    expect(within(vector).queryByRole("button", { name: "Remove" })).toBeNull();
    const postgis = screen.getByText("postgis", { selector: "td" }).closest("tr")!;
    expect(within(postgis).getByText("Operator")).toBeTruthy();
    expect(within(postgis).getByRole("button", { name: "Remove" })).toBeTruthy();
  });

  // spec: UI#postgres
  it("shows the error of a read that failed and keeps what the others read", async () => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/databases/list": {
          ok: false,
          error: { code: "internal", message: "cannot read the databases" },
        },
      }),
    });
    await loaded();
    expect(await screen.findByText(/cannot read the databases/)).toBeTruthy();
    // The clusters were read, so they are still listed.
    expect(row("main").getByText("18.3")).toBeTruthy();
    // What could not be read reads as unread, never as nothing being there.
    expect(section("main").getByText("The databases could not be read.")).toBeTruthy();
    expect(screen.queryByText("No databases are mapped to this cluster.")).toBeNull();
    expect(screen.queryByText("Unmapped databases")).toBeNull();
  });
});

describe("Postgres view held databases", () => {
  const onAnalytics = held({
    id: "h7",
    cluster: "analytics",
    app: "clinic-reports",
    dbname: "clinic_reports_main_held_1",
    reason: "Remapped to main",
  });
  const heldTable = (name: string) =>
    within(section(name).getByRole("table", { name: "Held databases" }));

  // spec: UI#postgres
  it("lists each cluster's own held databases with why and when each was held", async () => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/held/list": [held({ app: "clinic-central" }), onAnalytics],
      }),
    });
    await loaded();
    await screen.findByText("clinic_reports_main_held_1");
    const cells = (name: string) =>
      heldTable(name)
        .getAllByRole("row")
        .slice(1)
        .map((r) =>
          within(r)
            .getAllByRole("cell")
            .slice(0, 5)
            .map((c) => c.textContent),
        );
    expect(cells("main")).toEqual([
      ["clinic-central", "main", "clinic_main_held_1", "62d ago", "Unmapped"],
    ]);
    expect(cells("analytics")).toEqual([
      ["clinic-reports", "main", "clinic_reports_main_held_1", "62d ago", "Remapped to main"],
    ]);
  });

  // spec: UI#postgres
  it("shows a held listing that failed as unread, not as nothing held", async () => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/held/list": {
          ok: false,
          error: { code: "internal", message: "cannot read what is held" },
        },
      }),
    });
    await loaded();
    expect(await screen.findByText(/cannot read what is held/)).toBeTruthy();
    expect(section("main").getByText("The held databases could not be read.")).toBeTruthy();
  });

  // spec: UI#postgres
  // spec: UI#guarded-controls
  it("offers dropping only in the dangerous mode", async () => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/held/list": [onAnalytics] }),
      safetyMode: "write",
    });
    await loaded();
    await screen.findByText("clinic_reports_main_held_1");
    expect(button(heldTable("analytics"), "Drop").disabled).toBe(true);
  });

  // spec: UI#postgres
  it("asks before it drops, stating that the data is removed permanently", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/held/list": [onAnalytics],
        "/postgres/held/drop": { dropped: true },
      }),
      safetyMode: "dangerous",
    });
    await loaded();
    await screen.findByText("clinic_reports_main_held_1");
    fireEvent.click(button(heldTable("analytics"), "Drop"));
    expect(dialog().getByText(/Its data is removed permanently/)).toBeTruthy();
    expect(calls(request, "/postgres/held/drop")).toHaveLength(0);
    fireEvent.click(button(dialog(), "Drop"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual(["/postgres/held/drop", { id: "h7" }]),
    );
  });

  // spec: UI#postgres
  it.each([
    { held_databases: 0, text: null },
    { held_databases: 1, text: /It has 1 held database, which can no longer be restored on its own/ },
    { held_databases: 3, text: /It has 3 held databases, which can no longer be restored one by one/ },
  ])("says what deleting a cluster does to its $held_databases held databases", async (c) => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/clusters/list": [
          { ...main, held_databases: c.held_databases },
          { ...analytics, state: "failed", held_databases: c.held_databases },
        ],
      }),
      safetyMode: "dangerous",
    });
    await loaded();
    for (const name of ["main", "analytics"]) {
      fireEvent.click(button(row(name), "Delete"));
      if (c.text === null) expect(dialog().queryByText(/can no longer be restored/)).toBeNull();
      else expect(dialog().getByText(c.text)).toBeTruthy();
      fireEvent.click(button(dialog(), "Cancel"));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    }
  });

  // spec: UI#postgres
  it.each([
    { state: "starting", databases: 1, unmap: true },
    { state: "stopped", databases: 1, unmap: true },
    { state: "failed", databases: 1, unmap: true },
    { state: "running", databases: 1, unmap: false },
    { state: "unknown", databases: 1, unmap: false },
    { state: "failed", databases: 0, unmap: false },
  ] as const)(
    "deletes a $state cluster with $databases databases mapped, with its mappings: $unmap",
    async (c) => {
      const { request } = renderWithSession(<Postgres />, {
        fixtures: fixtures({
          "/postgres/clusters/list": [{ ...analytics, state: c.state, databases: c.databases }],
          "/postgres/clusters/delete": { deleted: true, held_id: "v", unmapped: [] },
        }),
        safetyMode: "dangerous",
      });
      await loaded();
      fireEvent.click(button(row("analytics"), "Delete"));
      const consequence = c.unmap
        ? /its Postgres databases are unmapped without being held, so their apps' workloads using them cannot start/
        : /The cluster stops, and its data is held/;
      expect(dialog().getByText(consequence)).toBeTruthy();
      fireEvent.click(button(dialog(), "Delete"));
      await waitFor(() =>
        expect(calls(request, "/postgres/clusters/delete").map(([, params]) => params)).toEqual([
          { name: "analytics", ...(c.unmap ? { unmap: true } : {}) },
        ]),
      );
    },
  );
});

describe("Postgres view controls", () => {
  // spec: UI#postgres
  // spec: UI#guarded-controls
  it("disables every control that changes state in the read mode", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures() });
    await loaded();
    for (const name of ["New", "Set budget", "Clear budget", "Add"]) {
      expect(button(within(document.body), name).disabled).toBe(true);
    }
    const r = row("main");
    for (const name of ["Edit", "Restart", "Delete"]) expect(button(r, name).disabled).toBe(true);
    for (const name of ["Remap", "Unmap"]) {
      for (const b of buttons(section("main"), name)) expect(b.disabled).toBe(true);
    }
    expect(button(section("analytics"), "Set override").disabled).toBe(true);
    expect(button(section("analytics"), "Remove").disabled).toBe(true);
    const unmapped = within(screen.getByText("Unmapped databases").parentElement!);
    expect(button(unmapped, "Map").disabled).toBe(true);
  });

  // spec: UI#postgres
  // spec: UI#guarded-controls
  it("leaves the write controls enabled in the write mode, and the dangerous ones disabled", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures(), safetyMode: "write" });
    await loaded();
    for (const name of ["New", "Set budget", "Clear budget"]) {
      expect(button(within(document.body), name).disabled).toBe(false);
    }
    const r = row("main");
    expect(button(r, "Edit").disabled).toBe(false);
    expect(button(r, "Restart").disabled).toBe(true);
    expect(button(r, "Delete").disabled).toBe(true);
    for (const b of buttons(section("main"), "Unmap")) expect(b.disabled).toBe(true);
    expect(button(section("analytics"), "Set override").disabled).toBe(true);
    const unmapped = within(screen.getByText("Unmapped databases").parentElement!);
    expect(button(unmapped, "Map").disabled).toBe(false);
  });

  // spec: UI#postgres
  it("enables every control in the dangerous mode", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures(), safetyMode: "dangerous" });
    await loaded();
    const r = row("main");
    for (const name of ["Edit", "Restart", "Delete"]) expect(button(r, name).disabled).toBe(false);
    for (const b of buttons(section("main"), "Unmap")) expect(b.disabled).toBe(false);
  });

  // spec: UI#postgres
  it("creates a cluster from what was filled in, leaving the rest to the server's defaults", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/clusters/create": { created: true } }),
      safetyMode: "write",
    });
    await loaded();
    fireEvent.click(button(within(document.body), "New"));
    fireEvent.change(dialog().getByLabelText("Name"), { target: { value: "reports" } });
    fireEvent.change(dialog().getByLabelText("Budget weight"), { target: { value: "2" } });
    fireEvent.click(button(dialog(), "Create"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/clusters/create",
        { name: "reports", priority: "high", budget_weight: 2 },
      ]),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  // spec: UI#postgres
  it("sends only what an edit changed", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/clusters/update": { updated: true } }),
      safetyMode: "write",
    });
    await loaded();
    fireEvent.click(button(row("analytics"), "Edit"));
    expect(button(dialog(), "Save").disabled).toBe(true);
    fireEvent.change(dialog().getByLabelText("Budget weight"), { target: { value: "1.5" } });
    fireEvent.click(button(dialog(), "Save"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/clusters/update",
        { name: "analytics", budget_weight: 1.5 },
      ]),
    );
  });

  // spec: UI#postgres
  it("asks for the catalog's image with null", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/clusters/update": { updated: true } }),
      safetyMode: "write",
    });
    await loaded();
    fireEvent.click(button(row("main"), "Edit"));
    fireEvent.click(dialog().getByLabelText("Use the host catalog's current image"));
    fireEvent.click(button(dialog(), "Save"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/clusters/update",
        { name: "main", base_image: null },
      ]),
    );
  });

  // spec: UI#postgres
  it("shows the server's refusal in the dialog and keeps it open", async () => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/clusters/update": {
          ok: false,
          error: { code: "requirements_invalid", message: "cluster analytics would be short" },
        },
      }),
      safetyMode: "write",
    });
    await loaded();
    fireEvent.click(button(row("analytics"), "Edit"));
    fireEvent.change(dialog().getByLabelText("Budget weight"), { target: { value: "9" } });
    fireEvent.click(button(dialog(), "Save"));
    expect(await dialog().findByText(/would be short/)).toBeTruthy();
    expect(screen.getByRole("dialog")).toBeTruthy();
  });

  // spec: UI#postgres
  it("sets the budget from a quantity and a processor count", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/budget/set": { updated: true } }),
      safetyMode: "write",
    });
    await loaded();
    fireEvent.click(button(within(document.body), "Set budget"));
    expect(button(dialog(), "Set budget").disabled).toBe(true);
    fireEvent.change(dialog().getByLabelText("Memory"), { target: { value: "4Gi" } });
    fireEvent.change(dialog().getByLabelText("Processors"), { target: { value: "2" } });
    fireEvent.click(button(dialog(), "Set budget"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/budget/set",
        { memory: 4 * GIB, processors: 2 },
      ]),
    );
  });

  // spec: UI#postgres
  it("marks the field whose value it cannot use, leaving the other alone", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures(), safetyMode: "write" });
    await loaded();
    fireEvent.click(button(within(document.body), "Set budget"));
    const memory = dialog().getByLabelText("Memory");
    const processors = dialog().getByLabelText("Processors");

    fireEvent.change(memory, { target: { value: "lots" } });
    expect(dialog().getByText(/Must be a quantity/)).toBeTruthy();
    expect(button(dialog(), "Set budget").disabled).toBe(true);
    // The other field keeps its own helper text.
    expect(dialog().getByText("Leave blank to keep it as it is.")).toBeTruthy();

    fireEvent.change(memory, { target: { value: "4Gi" } });
    fireEvent.change(processors, { target: { value: "2.5" } });
    expect(dialog().getByText("Must be a whole number greater than 0")).toBeTruthy();
    expect(button(dialog(), "Set budget").disabled).toBe(true);
    expect(dialog().queryByText(/Must be a quantity/)).toBeNull();

    fireEvent.change(processors, { target: { value: "2" } });
    expect(button(dialog(), "Set budget").disabled).toBe(false);
  });

  // spec: UI#postgres
  it("clears the budget with nulls, without asking", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/budget/set": { updated: true } }),
      safetyMode: "write",
    });
    await loaded();
    fireEvent.click(button(within(document.body), "Clear budget"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/budget/set",
        { memory: null, processors: null },
      ]),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  // spec: UI#postgres
  it("sets an override on a running cluster and removes one", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/clusters/settings": { updated: true, awaiting_restart: null, awaiting_restart_known: true },
      }),
      safetyMode: "dangerous",
    });
    await loaded();
    const under = section("analytics");
    fireEvent.change(under.getByLabelText("Setting"), { target: { value: "work_mem" } });
    fireEvent.change(under.getByLabelText("Value"), { target: { value: "128MB" } });
    fireEvent.click(button(under, "Set override"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/clusters/settings",
        { name: "analytics", set: { work_mem: "128MB" } },
      ]),
    );
    fireEvent.click(button(under, "Remove"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/clusters/settings",
        { name: "analytics", unset: ["work_mem"] },
      ]),
    );
  });

  // spec: UI#postgres
  it("offers no override while the cluster is not running", async () => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/clusters/list": [cluster({ name: "down", state: "stopped" })],
        "/postgres/databases/list": [],
      }),
      safetyMode: "write",
    });
    await screen.findByText("down", { selector: "td" });
    fireEvent.change(section("down").getByLabelText("Setting"), { target: { value: "work_mem" } });
    expect(button(section("down"), "Set override").disabled).toBe(true);
  });

  // spec: UI#postgres
  it("maps an unmapped database to a cluster, adopting only when asked", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/databases/map": { mapped: true } }),
      safetyMode: "write",
    });
    await loaded();
    const unmapped = within(screen.getByText("Unmapped databases").parentElement!);
    fireEvent.click(button(unmapped, "Map"));
    fireEvent.click(dialog().getByLabelText(/Adopt the database/));
    fireEvent.click(button(dialog(), "Map"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/databases/map",
        { app: "sync-hub", database: "main", cluster: "main", adopt: true },
      ]),
    );
  });

  const days = (n: number) => new Date(Date.now() - n * 24 * 3600 * 1000).toISOString();
  const heldOnMain: PostgresHeldDatabase[] = [
    held({ id: "h1", app: "sync-hub", dbname: "sync_hub_main_held_1", held_at: days(62) }),
    held({
      id: "h2",
      app: "sync-hub",
      dbname: "sync_hub_main_held_2",
      reason: "App uninstalled",
      held_at: days(3),
    }),
    held({ id: "h3", app: "clinic-central", dbname: "clinic_central_main_held_1" }),
    held({ id: "h4", app: "sync-hub", database: "other", dbname: "sync_hub_other_held_1" }),
  ];

  /** Open the dialog that maps sync-hub's database, with `list` answering the
   *  held listing. */
  async function openMap(list: Fixture, extra: Record<string, Fixture> = {}) {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/held/list": list,
        "/postgres/databases/map": { mapped: true },
        ...extra,
      }),
      safetyMode: "write",
    });
    await loaded();
    await act(async () => {});
    const unmapped = within(screen.getByText("Unmapped databases").parentElement!);
    fireEvent.click(button(unmapped, "Map"));
    return request;
  }
  const options = () =>
    dialog()
      .getAllByRole("radio")
      .map((radio) => (radio as HTMLInputElement).closest("label")!.textContent);
  const chosen = () =>
    (dialog().getAllByRole("radio") as HTMLInputElement[]).filter((radio) => radio.checked).length;
  const mapped = (request: { mock: { calls: unknown[][] } }) =>
    calls(request, "/postgres/databases/map").map(([, params]) => params);

  // spec: UI#postgres
  // spec: PGDA#held-databases
  it("offers the held databases of the same app and name, latest first, choosing none", async () => {
    const request = await openMap(heldOnMain);
    expect(options()).toEqual([
      "Restore sync_hub_main_held_2Held 3d ago: app uninstalled",
      "Restore sync_hub_main_held_1Held 62d ago: unmapped",
      "Create an empty database",
      "Adopt the database the cluster already holds as sync_hub_main",
    ]);
    expect(chosen()).toBe(0);
    expect(button(dialog(), "Map").disabled).toBe(true);

    fireEvent.click(dialog().getByLabelText(/sync_hub_main_held_1/));
    fireEvent.click(button(dialog(), "Map"));
    await waitFor(() =>
      expect(mapped(request)).toEqual([
        { app: "sync-hub", database: "main", cluster: "main", held_database_id: "h1" },
      ]),
    );
  });

  // spec: UI#postgres
  it("creates an empty database without being asked twice where the cluster holds none", async () => {
    const request = await openMap([]);
    expect(options()).toHaveLength(2);
    expect((dialog().getByLabelText("Create an empty database") as HTMLInputElement).checked).toBe(
      true,
    );
    fireEvent.click(button(dialog(), "Map"));
    await waitFor(() =>
      expect(mapped(request)).toEqual([{ app: "sync-hub", database: "main", cluster: "main" }]),
    );
  });

  // spec: UI#postgres
  it("opens on the cluster that holds the database, and drops the choice with the cluster", async () => {
    await openMap([
      held({
        id: "h9",
        app: "sync-hub",
        cluster: "analytics",
        dbname: "sync_hub_main_held_1",
      }),
    ]);
    expect(dialog().getByLabelText("Cluster").textContent).toBe("analytics");
    expect(chosen()).toBe(0);
    fireEvent.click(dialog().getByLabelText(/sync_hub_main_held_1/));
    expect(button(dialog(), "Map").disabled).toBe(false);

    const choose = (name: string) => {
      fireEvent.mouseDown(dialog().getByLabelText("Cluster"));
      fireEvent.click(within(screen.getByRole("listbox")).getByText(name));
    };
    choose("main");
    expect(options()).toHaveLength(2);
    expect((dialog().getByLabelText("Create an empty database") as HTMLInputElement).checked).toBe(
      true,
    );
    choose("analytics");
    expect(options()).toHaveLength(3);
    expect(chosen()).toBe(0);
    expect(button(dialog(), "Map").disabled).toBe(true);
  });

  // spec: UI#postgres
  it("says that the held databases could not be read, and chooses nothing for the operator", async () => {
    await openMap({ ok: false, error: { code: "internal", message: "cannot read what is held" } });
    expect(dialog().getByText("The held databases could not be read.")).toBeTruthy();
    expect(chosen()).toBe(0);
    expect(button(dialog(), "Map").disabled).toBe(true);
    fireEvent.click(dialog().getByLabelText("Create an empty database"));
    expect(button(dialog(), "Map").disabled).toBe(false);
  });

  // spec: UI#postgres
  it("shows why a restore was refused and keeps the dialog open", async () => {
    await openMap(heldOnMain, {
      "/postgres/databases/map": {
        ok: false,
        error: { code: "requirements_invalid", message: "cluster main already has a role" },
      },
    });
    fireEvent.click(dialog().getByLabelText(/sync_hub_main_held_2/));
    fireEvent.click(button(dialog(), "Map"));
    expect(await dialog().findByText(/already has a role/)).toBeTruthy();
    expect(button(dialog(), "Map").disabled).toBe(false);
  });

  // spec: UI#postgres
  it("adds and removes catalog entries", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/catalog/add": { updated: true },
        "/postgres/catalog/remove": { updated: true },
      }),
      safetyMode: "dangerous",
    });
    await loaded();
    fireEvent.click(button(within(document.body), "Add"));
    fireEvent.change(dialog().getByLabelText("Major version"), { target: { value: "18" } });
    fireEvent.change(dialog().getByLabelText("Extension name"), { target: { value: "timescaledb" } });
    fireEvent.change(dialog().getByLabelText("Image"), { target: { value: "registry.example.invalid/ts" } });
    fireEvent.change(dialog().getByLabelText("Library directories"), { target: { value: "lib\nlib/extra" } });
    fireEvent.change(dialog().getByLabelText("Environment"), { target: { value: "A=1\nB=two" } });
    fireEvent.click(button(dialog(), "Add"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/catalog/add",
        {
          kind: "extension",
          major: 18,
          image: "registry.example.invalid/ts",
          name: "timescaledb",
          library_dirs: ["lib", "lib/extra"],
          env: { A: "1", B: "two" },
        },
      ]),
    );

    const postgis = screen.getByText("postgis", { selector: "td" }).closest("tr")!;
    fireEvent.click(within(postgis).getByRole("button", { name: "Remove" }));
    fireEvent.click(button(dialog(), "Remove"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/catalog/remove",
        { kind: "extension", major: 18, name: "postgis" },
      ]),
    );
  });

  // spec: UI#postgres
  it("refuses an environment line that is not NAME=value before sending it", async () => {
    renderWithSession(<Postgres />, { fixtures: fixtures(), safetyMode: "write" });
    await loaded();
    fireEvent.click(button(within(document.body), "Add"));
    fireEvent.change(dialog().getByLabelText("Major version"), { target: { value: "18" } });
    fireEvent.change(dialog().getByLabelText("Extension name"), { target: { value: "x" } });
    fireEvent.change(dialog().getByLabelText("Image"), { target: { value: "i" } });
    fireEvent.change(dialog().getByLabelText("Environment"), { target: { value: "oops" } });
    expect(dialog().getByText(/is not NAME=value/)).toBeTruthy();
    expect(button(dialog(), "Add").disabled).toBe(true);
  });
});

describe("Postgres view confirmations", () => {
  const cases: Array<{
    action: string;
    open: () => void;
    consequence: RegExp;
    method: string;
    params: unknown;
    confirm: string;
  }> = [
    {
      action: "restart",
      open: () => fireEvent.click(button(row("main"), "Restart")),
      consequence: /Every app with a database on the cluster loses its connections while it restarts/,
      method: "/postgres/clusters/restart",
      params: { name: "main" },
      confirm: "Restart",
    },
    {
      action: "delete",
      open: () => fireEvent.click(button(row("main"), "Delete")),
      consequence: /The cluster stops, and its data is held, awaiting the operator's confirmation/,
      method: "/postgres/clusters/delete",
      params: { name: "main" },
      confirm: "Delete",
    },
    {
      action: "unmap",
      open: () => fireEvent.click(button(section("analytics"), "Unmap")),
      consequence: /Its database is held on the cluster, and its app's workloads using it cannot start/,
      method: "/postgres/databases/unmap",
      params: { app: "warehouse", database: "events" },
      confirm: "Unmap",
    },
  ];

  // spec: UI#postgres
  it.each(cases)("asks before it will $action, stating the consequence", async (c) => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({ [c.method]: { ok: true } }),
      safetyMode: "dangerous",
    });
    await loaded();
    c.open();
    expect(dialog().getByText(c.consequence)).toBeTruthy();
    expect(calls(request, c.method)).toHaveLength(0);

    fireEvent.click(button(dialog(), "Cancel"));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(calls(request, c.method)).toHaveLength(0);

    c.open();
    fireEvent.click(button(dialog(), c.confirm));
    await waitFor(() => expect(request.mock.calls).toContainEqual([c.method, c.params]));
  });

  // spec: UI#postgres
  it("asks before it remaps, naming the other clusters and stating the consequence", async () => {
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({ "/postgres/databases/remap": { remapped: true } }),
      safetyMode: "dangerous",
    });
    await loaded();
    fireEvent.click(button(section("analytics"), "Remap"));
    expect(
      dialog().getByText(
        /Its database on the previous cluster is held, and its app uses the one placed on the target/,
      ),
    ).toBeTruthy();
    expect(calls(request, "/postgres/databases/remap")).toHaveLength(0);
    fireEvent.click(button(dialog(), "Remap"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/postgres/databases/remap",
        { app: "warehouse", database: "events", cluster: "main" },
      ]),
    );
  });

  // spec: UI#postgres
  it("shows the server's reason a cluster could not be deleted, and keeps the lists as they were", async () => {
    renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/clusters/delete": {
          ok: false,
          error: {
            code: "requirements_invalid",
            message: "databases are mapped to main: clinic-central main",
          },
        },
      }),
      safetyMode: "dangerous",
    });
    await loaded();
    fireEvent.click(button(row("main"), "Delete"));
    fireEvent.click(button(dialog(), "Delete"));
    expect(await dialog().findByText(/databases are mapped to main/)).toBeTruthy();
    expect(row("main").getByText("18.3")).toBeTruthy();
  });
});

describe("Postgres view freshness", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  const ev = (type: string, id: string): SeedlingEvent => ({
    type,
    timestamp: "2026-12-01T10:00:00Z",
    id,
  });

  function mount(events: SeedlingEvent[], fx: Record<string, Fixture>) {
    const { client, request } = makeFakeClient(fx);
    // One session across renders: a new one would make every query read again.
    const session = { token: "t", actor: {}, client, wt: {} };
    const ui = (evs: SeedlingEvent[]) => (
      <MemoryRouter>
        <SafetyModeProvider>
          <SessionContext.Provider
            value={
              {
                session,
                events: evs,
              } as unknown as React.ContextType<typeof SessionContext>
            }
          >
            <Postgres />
          </SessionContext.Provider>
        </SafetyModeProvider>
      </MemoryRouter>
    );
    const view = render(ui(events));
    return { view, ui, request };
  }

  // spec: UI#postgres
  it.each([
    "PostgresClusterCreated",
    "PostgresClusterUpdated",
    "PostgresClusterRestarted",
    "PostgresClusterDeleted",
    "PostgresBudgetUpdated",
    "PostgresCatalogChanged",
    "PostgresDatabaseMapped",
    "PostgresDatabaseRemapped",
    "PostgresDatabaseUnmapped",
    "PostgresDatabaseHeld",
    "PostgresHeldDatabaseDropped",
  ])("reads every listing again on %s, and not on another event", async (type) => {
    const { view, ui, request } = mount([], fixtures());
    await loaded();
    const before = request.mock.calls.length;

    view.rerender(ui([ev("AppUpdated", "e0")]));
    await act(async () => {});
    expect(request.mock.calls.length).toBe(before);

    view.rerender(ui([ev(type, "e1"), ev("AppUpdated", "e0")]));
    await waitFor(() => expect(request.mock.calls.length).toBe(before + 5));
    for (const method of [
      "/postgres/clusters/list",
      "/postgres/budget/get",
      "/postgres/databases/list",
      "/postgres/held/list",
      "/postgres/catalog/list",
    ]) {
      expect(calls(request, method).length).toBeGreaterThanOrEqual(2);
    }
  });

  // spec: UI#postgres
  it("reads nothing while the tab is hidden, and reads once it is shown again", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    try {
      const { request } = renderWithSession(<Postgres />, { fixtures: fixtures() });
      await screen.findByText("extension vector unavailable");
      const before = calls(request, "/postgres/databases/list").length;
      await act(async () => {
        await vi.advanceTimersByTimeAsync(30000);
      });
      expect(calls(request, "/postgres/databases/list").length).toBe(before);

      hidden.mockReturnValue(false);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(5200);
      });
      expect(calls(request, "/postgres/databases/list").length).toBeGreaterThan(before);
    } finally {
      hidden.mockRestore();
    }
  });

  // spec: UI#postgres
  it("waits longer each time while what it waits on stands unchanged", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { request } = renderWithSession(<Postgres />, { fixtures: fixtures() });
    await screen.findByText("extension vector unavailable");
    const reads = () => calls(request, "/postgres/databases/list").length;
    const first = reads();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5200);
    });
    expect(reads()).toBe(first + 1);

    // The next wait is twice as long, so the same step reads nothing.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5200);
    });
    expect(reads()).toBe(first + 1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5200);
    });
    expect(reads()).toBe(first + 2);
  });

  // spec: UI#postgres
  it("reads the listings again while a database is not ready, and stops once it is", async () =>{
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let ready = false;
    const { request } = renderWithSession(<Postgres />, {
      fixtures: fixtures({
        "/postgres/databases/list": () =>
          databases.map((d) =>
            d.not_ready ? { ...d, ready, not_ready: ready ? null : d.not_ready } : d,
          ),
      }),
    });
    await screen.findByText("extension vector unavailable");
    ready = true;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5200);
    });
    await waitFor(() => expect(screen.queryByText("extension vector unavailable")).toBeNull());
    const settledAt = calls(request, "/postgres/databases/list").length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(12000);
    });
    expect(calls(request, "/postgres/databases/list").length).toBe(settledAt);
  });
});

