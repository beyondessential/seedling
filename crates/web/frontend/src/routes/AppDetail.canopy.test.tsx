import { fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderWithSession } from "../test/harness";
import type { AppChecks } from "../lib/types";
import { baseFixtures, dataVolume, makeDetail, makeWebDeployment } from "./AppDetail.fixtures";
import AppDetail from "./AppDetail";

const checks: AppChecks = {
  applications: [
    {
      type: "tamanu",
      key: "myapp",
      status: "running",
      checks: [
        {
          source: "alertd",
          check: "sync",
          result: "passed",
          detail: {},
          pod: { type: "deployment", name: "web" },
          reported_at: "2026-12-08T00:00:00Z",
          expired: false,
        },
      ],
    },
    {
      type: "postgres",
      key: "myapp/postgres",
      status: "degraded",
      checks: [
        {
          source: "alertd",
          check: "wal",
          result: "broken",
          detail: {},
          pod: { type: "deployment", name: "web" },
          reported_at: "2026-12-07T00:00:00Z",
          expired: true,
        },
      ],
    },
  ],
  reporters: [
    {
      type: "deployment",
      name: "web",
      anonymous: false,
      declared: true,
      reported_at: "2026-12-08T00:00:00Z",
      expires_at: "2026-12-08T00:10:00Z",
    },
    {
      type: "deployment",
      name: "worker",
      anonymous: false,
      declared: true,
      reported_at: null,
      expires_at: null,
    },
  ],
};

const detail = makeDetail({
  canopy_type: "tamanu",
  canopy_applications: [
    { type: "tamanu", status: "running" },
    { type: "postgres", status: "degraded" },
  ],
  resources: [
    makeWebDeployment(),
    makeWebDeployment({ name: "database", canopy_type: "postgres" }),
    dataVolume,
  ],
});

function mount(route = "/apps/myapp") {
  return renderWithSession(<AppDetail />, {
    route,
    path: "/apps/:name",
    fixtures: { ...baseFixtures(detail), "/apps/checks": checks },
  });
}

describe("AppDetail Canopy applications", () => {
  // spec: UI#app-detail
  it("shows the type a resource declares beside the resource", async () => {
    mount();
    const database = (await screen.findAllByText("database"))[0].parentElement!;
    expect(within(database).getByText("postgres")).toBeTruthy();
    const web = screen.getAllByText("web")[0].parentElement!;
    expect(within(web).queryByText("postgres")).toBeNull();
  });

  // spec: UI#app-detail
  it("filters the resources and checks to one application, and clears the filter", async () => {
    mount();
    expect(await screen.findByText("database")).toBeTruthy();
    expect(await screen.findByText("sync")).toBeTruthy();

    const filter = screen.getByText("Canopy application").parentElement!;
    fireEvent.click(within(filter).getByText("postgres"));
    expect(screen.getByText("database")).toBeTruthy();
    expect(screen.queryByText("data")).toBeNull();
    expect(screen.queryByText("sync")).toBeNull();
    expect(screen.getByText("wal")).toBeTruthy();

    fireEvent.click(screen.getByText("Clear filter"));
    expect(screen.getByText("sync")).toBeTruthy();
    expect(screen.getByText("data")).toBeTruthy();
  });

  // spec: UI#app-detail
  it("preselects the application a link names", async () => {
    mount("/apps/myapp?application=postgres");
    expect(await screen.findByText("wal")).toBeTruthy();
    expect(screen.queryByText("sync")).toBeNull();
    expect(screen.getByText("Clear filter")).toBeTruthy();
  });

  // spec: UI#app-detail
  it("shows each reported check with its result and marks an expired report", async () => {
    mount();
    const sync = (await screen.findByText("sync")).closest("tr")!;
    expect(within(sync).getByText("passed")).toBeTruthy();
    expect(within(sync).getByText("alertd")).toBeTruthy();
    const wal = screen.getByText("wal").closest("tr")!;
    expect(within(wal).getByText("expired")).toBeTruthy();
  });

  // spec: UI#app-detail
  it("marks a declared reporting pod whose report is not held", async () => {
    mount();
    const worker = (await screen.findByText("worker")).parentElement!;
    expect(within(worker).getByText("no report held")).toBeTruthy();
  });
});
