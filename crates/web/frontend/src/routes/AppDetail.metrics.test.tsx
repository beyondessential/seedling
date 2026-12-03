import { fireEvent, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import type { AppResource, MetricsQueryParams } from "../lib/types";
import { renderWithSession } from "../test/harness";
import { plots } from "../test/uplotMock";
import AppDetail from "./AppDetail";
import { baseFixtures, dataVolume, makeDetail, makeWebDeployment } from "./AppDetail.fixtures";

const ingress: AppResource = {
  name: "public",
  type: "ingress",
  instances: [],
  faults: [],
  def: {
    kind: "ingress",
    service: "web",
    hostname: "hello-world.demo.internal",
    port: 443,
    tls: false,
    dtls: false,
    http_terminate: "http1",
    redirect: null,
    description: null,
  },
};

const job: AppResource = { ...makeWebDeployment({ name: "migrate", type: "job" }) };

function mount(fixtures: Record<string, unknown>) {
  return renderWithSession(<AppDetail />, {
    route: "/apps/myapp",
    path: "/apps/:name",
    fixtures,
  });
}

const detail = (resources: AppResource[]) =>
  baseFixtures(makeDetail({ resources: [...resources] }));

beforeEach(() => {
  plots.length = 0;
});

// spec: UI#operator-capabilities
describe("AppDetail metrics", () => {
  it("expands every section when it loads", async () => {
    mount(detail([makeWebDeployment()]));
    await screen.findByText("gen 4");
    const toggles = screen
      .getAllByRole("button")
      .filter((b) => b.hasAttribute("aria-expanded") && b.hasAttribute("aria-controls"));
    expect(toggles.length).toBeGreaterThanOrEqual(8);
    for (const toggle of toggles) expect(toggle.getAttribute("aria-expanded")).toBe("true");
  });

  it("collapses a section under its heading", async () => {
    mount(detail([makeWebDeployment()]));
    await screen.findByText("gen 4");
    const body = document.getElementById(
      screen.getByRole("button", { name: "Params" }).getAttribute("aria-controls")!,
    )!;
    expect(body.hidden).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Params" }));
    expect(body.hidden).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Params" }));
    expect(body.hidden).toBe(false);
  });

  it("places Metrics after Resources", async () => {
    mount(detail([makeWebDeployment()]));
    await screen.findByText("gen 4");
    const names = screen
      .getAllByRole("button")
      .filter((b) => b.hasAttribute("aria-controls"))
      .map((b) => b.textContent);
    expect(names.indexOf("Metrics")).toBe(names.indexOf("Resources") + 1);
  });

  it("hides the range buttons with the Metrics section", async () => {
    mount(detail([makeWebDeployment()]));
    expect(await screen.findByRole("button", { name: "9d" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Metrics" }));
    expect(screen.queryByRole("button", { name: "9d" })).toBeNull();
  });

  it("graphs each workload and each ingress hostname of the app", async () => {
    const { request } = mount(detail([makeWebDeployment(), job, ingress, dataVolume]));
    await screen.findByText("gen 4");
    await waitFor(() => expect(screen.getByText("hello-world.demo.internal")).toBeTruthy());
    const queries = request.mock.calls
      .filter((c) => c[0] === "/metrics/query")
      .map((c) => c[1] as MetricsQueryParams);
    const cpu = queries.filter((q) => q.metric === "app_cpu_seconds_total").map((q) => q.labels);
    expect(cpu).toContainEqual({ app: "myapp", resource: "deployment/web" });
    expect(cpu).toContainEqual({ app: "myapp", resource: "job/migrate" });
    expect(queries.find((q) => q.metric === "ingress_requests_total")?.labels).toEqual({
      app: "myapp",
      hostname: "hello-world.demo.internal",
    });
    expect(queries.find((q) => q.metric === "app_volume_used_bytes")?.labels).toEqual({
      app: "myapp",
    });
  });

  it("draws a graph from the series the server returns", async () => {
    mount({
      ...detail([makeWebDeployment()]),
      "/metrics/query": (p: MetricsQueryParams) => ({
        metric: p.metric,
        kind: "gauge",
        step: 60,
        series: [
          {
            labels: p.labels ?? {},
            points: [{ at: "2026-12-03T00:00:00Z", min: 1, max: 3, avg: 2 }],
          },
        ],
      }),
    });
    await waitFor(() => expect(plots.length).toBeGreaterThan(0));
  });

  it("moves the graphs' range to the present when the page is refreshed", async () => {
    const { request } = mount({
      ...detail([makeWebDeployment()]),
      "/metrics/query": (p: MetricsQueryParams) => ({
        metric: p.metric,
        kind: "gauge",
        step: 60,
        series: [],
      }),
    });
    await screen.findByText("gen 4");
    const ends = () =>
      new Set(
        request.mock.calls
          .filter((c) => c[0] === "/metrics/query")
          .map((c) => (c[1] as MetricsQueryParams).to),
      );
    await waitFor(() => expect(ends().size).toBe(1));
    await new Promise((resolve) => setTimeout(resolve, 1100));
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(ends().size).toBe(2));
  });

  it("shows the error of a failed query among the graphs", async () => {
    mount({
      ...detail([makeWebDeployment()]),
      "/metrics/query": { ok: false, error: { code: "internal", message: "store unreadable" } },
    });
    expect((await screen.findAllByText(/store unreadable/)).length).toBeGreaterThan(0);
    expect(plots).toHaveLength(0);
  });
});
