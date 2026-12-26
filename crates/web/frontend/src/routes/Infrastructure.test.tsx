import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { InfraComponent, InfraInstance, InfraStatus, MetricsQueryParams } from "../lib/types";
import { renderWithSession } from "../test/harness";
import Infrastructure from "./Infrastructure";

const CADDY = "ghcr.io/beyondessential/seedling-caddy";
const hoursAgo = (h: number) => new Date(Date.now() - h * 3_600_000).toISOString();

const instance = (members: Partial<InfraInstance> = {}): InfraInstance => ({
  name: null,
  serving: true,
  version: "0.26.1",
  image: null,
  started_at: hoursAgo(3),
  replaced_libraries: null,
  ...members,
});
const seedling: InfraComponent = {
  state: "running",
  software: "Seedling",
  version: "0.26.1",
  image: null,
  instances: [instance()],
};
const green = instance({ name: "green", version: "2.11.9", image: `${CADDY}:2.11.9-2` });
const status: InfraStatus = {
  proxy: {
    state: "running",
    software: "Caddy",
    version: "2.11.9",
    image: `${CADDY}:2.11.9-2`,
    instances: [green],
  },
  resolver: {
    state: "stopped",
    software: "CoreDNS",
    version: "1.12.1",
    image: "docker.io/coredns/coredns:1.12.1",
    instances: [],
  },
  nat64: {
    state: "inactive",
    software: "Tayga",
    version: "0.9.6",
    image: "ghcr.io/apalrd/tayga@sha256:57d60923429d5ca6f488b8d6caba",
    instances: [],
  },
  daemon: seedling,
  web: seedling,
  mesh: { ...seedling, instances: [instance({ replaced_libraries: [] })] },
};
const outdatedMesh = { ...seedling, instances: [instance({ version: "0.25.0" })] };

function renderStatus(overrides: Partial<InfraStatus> = {}) {
  return renderWithSession(<Infrastructure />, {
    fixtures: { "/infra/status": { ...status, ...overrides } },
  });
}
const rowOf = async (label: string) =>
  (await screen.findByRole("cell", { name: label })).closest("tr") as HTMLElement;
const cells = (row: HTMLElement) =>
  within(row)
    .getAllByRole("cell")
    .slice(0, 5)
    .map((c) => c.textContent);

// spec: UI#infrastructure
describe("Infrastructure", () => {
  it("shows each component's state, software, image, instance and start", async () => {
    renderStatus();
    expect(cells(await rowOf("Proxy"))).toEqual([
      "Proxy",
      "running",
      `Caddy 2.11.9${CADDY}:2.11.9-2`,
      "green",
      "3h ago",
    ]);
    expect(cells(await rowOf("Resolver")).slice(1, 2)).toEqual(["stopped"]);
    expect(cells(await rowOf("NAT64"))).toEqual([
      "NAT64",
      "inactive",
      "Tayga 0.9.6ghcr.io/apalrd/tayga@sha256:57d60923429d",
      "—",
      "—",
    ]);
    expect(cells(await rowOf("Daemon"))).toEqual(["Daemon", "running", "Seedling 0.26.1", "—", "3h ago"]);
    expect(await rowOf("Web")).toBeTruthy();
  });

  it("shows what an instance runs where that is not what its component runs", async () => {
    const old = { ...green, version: null, image: `${CADDY}:old` };
    renderStatus({ proxy: { ...status.proxy, instances: [old] } });
    expect(cells(await rowOf("Proxy"))[2]).toBe(`Caddy of an unknown version${CADDY}:old`);
  });

  it("lists an upgrade's two instances and which is serving", async () => {
    renderStatus({
      proxy: {
        ...status.proxy,
        state: "upgrading",
        instances: [
          instance({ name: "blue", version: "2.11.8", image: `${CADDY}:2.11.8-1` }),
          { ...green, serving: false },
        ],
      },
    });
    expect(cells(await rowOf("Proxy")).slice(1, 3)).toEqual(["upgrading", "Caddy 2.11.8 → 2.11.9"]);
    expect(cells(await rowOf("blue")).slice(1, 3)).toEqual([
      "serving",
      `Caddy 2.11.8${CADDY}:2.11.8-1`,
    ]);
    expect(cells(await rowOf("green"))[1]).toBe("starting");
  });

  it("tells what could not be determined from what is stopped", async () => {
    renderStatus({
      proxy: { ...status.proxy, state: null, instances: null },
      daemon: { ...seedling, instances: [instance({ started_at: null })] },
    });
    const proxy = cells(await rowOf("Proxy"));
    expect(proxy[1]).toBe("unknown");
    expect(proxy.slice(3)).toEqual(["unknown", "unknown"]);
    expect(cells(await rowOf("Daemon"))[4]).toBe("unknown");
  });

  it("leads to each component's logs", async () => {
    renderStatus();
    await rowOf("Proxy");
    for (const label of ["Proxy", "Resolver", "NAT64", "Daemon", "Web"]) {
      expect(screen.getByRole("button", { name: `View ${label} logs` })).toBeTruthy();
    }
  });

  it("refreshes while it is open", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const { request } = renderStatus();
      await rowOf("Proxy");
      const asked = () => request.mock.calls.filter(([m]) => m === "/infra/status").length;
      const graphed = () => request.mock.calls.filter(([m]) => m === "/metrics/query").length;
      expect(asked()).toBe(1);
      await waitFor(() => expect(graphed()).toBeGreaterThan(0));
      const before = graphed();
      await vi.advanceTimersByTimeAsync(10_000);
      await waitFor(() => expect(asked()).toBe(2));
      // The graphs below the components are refreshed with them.
      await waitFor(() => expect(graphed()).toBeGreaterThan(before));
    } finally {
      vi.useRealTimers();
    }
  });

  it("leaves the graphs alone while the metrics section is closed", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const { request } = renderStatus();
      await rowOf("Proxy");
      const asked = () => request.mock.calls.filter(([m]) => m === "/infra/status").length;
      const graphed = () => request.mock.calls.filter(([m]) => m === "/metrics/query").length;
      fireEvent.click(screen.getByRole("button", { name: "Metrics" }));
      const closed = graphed();
      await vi.advanceTimersByTimeAsync(10_000);
      await waitFor(() => expect(asked()).toBe(2));
      // The components above are read again; the graphs nobody is shown are not.
      expect(graphed()).toBe(closed);
    } finally {
      vi.useRealTimers();
    }
  });

  it("graphs the proxy's and the resolver's metrics", async () => {
    const { request } = renderStatus();
    await waitFor(() => {
      const metrics = request.mock.calls
        .filter(([m]) => m === "/metrics/query")
        .map(([, p]) => (p as MetricsQueryParams).metric);
      expect(metrics).toContain("seedling_proxy_requests_total");
      expect(metrics).toContain("seedling_dns_queries_total");
    });
    expect(screen.getByText("Proxy", { selector: "p" })).toBeTruthy();
    expect(screen.getByText("Resolver", { selector: "p" })).toBeTruthy();
  });

  it("offers to replace a mesh process of another version than the one installed", async () => {
    const { request } = renderWithSession(<Infrastructure />, {
      safetyMode: "dangerous",
      fixtures: {
        "/infra/status": { ...status, mesh: outdatedMesh },
        "/mesh/process/replace": { version: "0.26.1", previous_version: "0.25.0" },
      },
    });
    expect((await rowOf("Mesh")).textContent).toContain("Seedling 0.25.00.26.1 installed");
    fireEvent.click(screen.getByRole("button", { name: "Replace the mesh process" }));
    const dialog = screen.getByRole("dialog");
    expect(dialog.textContent).toContain("Connections over the mesh can drop.");
    expect(request).not.toHaveBeenCalledWith("/mesh/process/replace", expect.anything());
    fireEvent.click(within(dialog).getByRole("button", { name: "Replace" }));
    await waitFor(() => expect(request).toHaveBeenCalledWith("/mesh/process/replace", {}));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("offers to replace a mesh process whose libraries were updated", async () => {
    const mesh = { ...seedling, instances: [instance({ replaced_libraries: ["libc.so.6"] })] };
    renderWithSession(<Infrastructure />, {
      safetyMode: "dangerous",
      fixtures: { "/infra/status": { ...status, mesh } },
    });
    expect((await rowOf("Mesh")).textContent).toContain("libc.so.6 has been updated since it started");
    fireEvent.click(screen.getByRole("button", { name: "Replace the mesh process" }));
    expect(screen.getByRole("dialog").textContent).toContain("uses the updated libc.so.6");
  });

  it("offers no replacement where the mesh process is current or unknown", async () => {
    const { unmount } = renderStatus();
    expect((await rowOf("Mesh")).textContent).not.toContain("updates");
    expect(screen.queryByRole("button", { name: "Replace the mesh process" })).toBeNull();
    unmount();
    const unsure = renderStatus({ mesh: seedling });
    expect((await rowOf("Mesh")).textContent).toContain("library updates unknown");
    expect(screen.queryByRole("button", { name: "Replace the mesh process" })).toBeNull();
    unsure.unmount();
    renderStatus({ mesh: { ...seedling, instances: null } });
    await rowOf("Mesh");
    expect(screen.queryByRole("button", { name: "Replace the mesh process" })).toBeNull();
  });
});
