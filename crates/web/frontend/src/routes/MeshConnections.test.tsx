import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { exportLines } from "../lib/connections";
import type { MeshConnection } from "../lib/types";
import { renderWithSession, type RenderWithSessionOptions } from "../test/harness";
import MeshConnections from "./MeshConnections";

const LIST = "/mesh/connections/list";

const entry = (connection_id: number, members: Partial<MeshConnection> = {}): MeshConnection => ({
  connection_id,
  direction: "in",
  node_id: "facility",
  mesh_name: "facility.mesh.internal",
  description: "Facility A",
  service: "sync",
  port: 80,
  protocol: "tcp",
  state: "closed",
  reason: null,
  count: 1,
  opened_at: "2026-12-27T14:01:40Z",
  closed_at: "2026-12-27T14:01:52Z",
  bytes_sent: 6_100_000,
  bytes_received: 310,
  ...members,
});
const refusal = (
  id: number,
  reason: MeshConnection["reason"],
  members: Partial<MeshConnection> = {},
) => entry(id, { state: "refused", reason, bytes_sent: null, bytes_received: null, ...members });

/** The log as the server pages and narrows it. */
function show(log: MeshConnection[], pageSize = 100, fixtures: RenderWithSessionOptions["fixtures"] = {}) {
  const { request } = renderWithSession(<MeshConnections />, {
    fixtures: {
      [LIST]: (params: unknown) => {
        const { before = Infinity, node, service } = params as Record<string, never>;
        const found = log.filter(
          (e) =>
            e.connection_id < before &&
            (node === undefined || e.mesh_name === node) &&
            (service === undefined || e.service === service),
        );
        return { connections: found.slice(0, pageSize), more: found.length > pageSize };
      },
      "/mesh/nodes/list": {
        nodes: [{ mesh_name: "backup.mesh.internal", description: "Backup central" }],
        unlisted: 0,
      },
      "/mesh/services/list": [{ name: "reports" }],
      ...fixtures,
    },
  });
  return request;
}

const rows = async () => {
  const table = await screen.findByRole("table", { name: "Connections" });
  return within(table)
    .getAllByRole("row")
    .slice(1)
    .map((row) => within(row).getAllByRole("cell").map((cell) => cell.textContent));
};
const search = (field: string) => screen.getByRole("combobox", { name: field });
const button = (name: string) => screen.getByRole("button", { name }) as HTMLButtonElement;

afterEach(() => vi.restoreAllMocks());

// spec: UI#connection-log
describe("MeshConnections", () => {
  it("tells what is open, closed, lost and refused apart", async () => {
    show([
      entry(9, { state: "open", closed_at: null }),
      entry(8),
      refusal(7, "not_offered", { count: 14 }),
      entry(6, { state: "lost", closed_at: null, bytes_sent: null, bytes_received: null }),
      refusal(5, "node_unreachable", { direction: "out", service: null, port: 5432 }),
      refusal(4, "not_offered", { service: null }),
      refusal(3, "not_offered", { direction: "out" }),
      refusal(2, "target_refused", { description: null }),
    ]);
    const time = (at: string) =>
      new Date(at).toLocaleString(undefined, {
        hour: "2-digit",
        minute: "2-digit",
        second: "2-digit",
      });
    const closed = time("2026-12-27T14:01:52Z");
    expect((await rows()).map((cells) => cells.slice(1))).toEqual([
      ["open", "from Facility A", "sync 80/tcp", "5.8 MiB", "310 B"],
      [closed, "from Facility A", "sync 80/tcp", "5.8 MiB", "310 B"],
      [`refused 14 times until ${closed}`, "from Facility A", "sync 80/tcpno access", "", ""],
      ["lost", "from Facility A", "sync 80/tcp", "", ""],
      ["refused", "to Facility A", "5432/tcpnode out of reach", "", ""],
      ["refused", "from Facility A", "80/tcpno such service", "", ""],
      ["refused", "to Facility A", "sync 80/tcpnot offered to this server", "", ""],
      ["refused", "from facility.mesh.internal", "sync 80/tcprefused by its target", "", ""],
    ]);
  });

  it("loads older entries until there are none", async () => {
    const request = show([entry(3), entry(2), entry(1)], 2);
    expect(await rows()).toHaveLength(2);
    fireEvent.click(button("Load older"));
    await waitFor(async () => expect(await rows()).toHaveLength(3));
    expect(request).toHaveBeenCalledWith(LIST, { limit: 100, before: 2 });
    expect(screen.queryByRole("button", { name: "Load older" })).toBeNull();
  });

  it("searches by node, service and time", async () => {
    const request = show([
      entry(2),
      entry(1, { mesh_name: "gone.mesh.internal", description: "Old clinic", service: "labs" }),
    ]);
    expect(await rows()).toHaveLength(2);
    // What the log has is offered beside what the host knows of.
    fireEvent.mouseDown(search("Node"));
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual([
      "Backup centralbackup.mesh.internal",
      "Facility Afacility.mesh.internal",
      "Old clinicgone.mesh.internal",
    ]);
    fireEvent.click(screen.getByRole("option", { name: /Old clinic/ }));
    await waitFor(async () => expect(await rows()).toHaveLength(1));
    fireEvent.change(search("Service"), { target: { value: "never" } });
    fireEvent.blur(search("Service"));
    expect(await screen.findByText("No connections.")).toBeTruthy();
    expect(button("Export").disabled).toBe(true);
    fireEvent.change(screen.getByLabelText("From"), { target: { value: "2026-12-20T00:00" } });
    fireEvent.change(screen.getByLabelText("To"), { target: { value: "2026-12-21T00:00" } });
    await waitFor(() =>
      expect(request).toHaveBeenLastCalledWith(LIST, {
        node: "gone.mesh.internal",
        service: "never",
        from: new Date("2026-12-20T00:00").toISOString(),
        to: new Date("2026-12-21T00:00").toISOString(),
        limit: 100,
      }),
    );
  });

  it("exports everything the search finds, not only what is listed", async () => {
    const saved: Blob[] = [];
    Object.assign(URL, {
      createObjectURL: (blob: Blob) => {
        saved.push(blob);
        return "blob:test";
      },
      revokeObjectURL: () => undefined,
    });
    const click = vi.spyOn(HTMLAnchorElement.prototype, "click").mockReturnValue(undefined);
    const log = [entry(3), entry(2), entry(1)];
    show(log, 2);
    expect(await rows()).toHaveLength(2);
    fireEvent.click(button("Export"));
    await waitFor(() => expect(click).toHaveBeenCalled());
    const all = await exportLines(async () => ({ connections: log, more: false }));
    expect(await saved[0].text()).toBe(all.join(""));
  });

  it("saves nothing where the log cannot be read to its end", async () => {
    const createObjectURL = vi.fn();
    Object.assign(URL, { createObjectURL });
    let reads = 0;
    show([], 2, {
      [LIST]: () => {
        reads += 1;
        return reads < 3
          ? { connections: [entry(9 - reads)], more: true }
          : { ok: false, error: { code: "internal", message: "disk trouble" } };
      },
    });
    await rows();
    fireEvent.click(button("Export"));
    expect(await screen.findByText(/disk trouble/)).toBeTruthy();
    expect(createObjectURL).not.toHaveBeenCalled();
  });

  it("says that the log cannot be read in place of the list", async () => {
    show([], 100, {
      [LIST]: { ok: false, error: { code: "internal", message: "disk trouble" } },
    });
    expect(await screen.findByText("The connection log cannot be read")).toBeTruthy();
    expect(screen.getByText(/disk trouble/)).toBeTruthy();
    expect(screen.queryByText("No connections.")).toBeNull();
  });

  it("lists connections while the node itself cannot be used", async () => {
    const refused = { ok: false, error: { code: "mesh_unavailable", message: "unreadable" } };
    show([entry(1)], 100, { "/mesh/nodes/list": refused, "/mesh/services/list": refused });
    expect(await rows()).toHaveLength(1);
    expect(screen.queryByText(/unreadable/)).toBeNull();
  });
});
