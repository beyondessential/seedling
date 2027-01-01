import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { MeshFound, MeshFoundService, MeshNodeSummary } from "../lib/types";
import { renderWithSession } from "../test/harness";
import FindServices from "./FindServices";

const FIND = "/mesh/services/find";

const node = (id: string, members: Partial<MeshNodeSummary> = {}): MeshNodeSummary => ({
  node_id: id,
  mesh_name: `${id}.mesh.internal`,
  description: `The ${id}`,
  node_type: "host_signer",
  dormant: false,
  ...members,
});
const service = (
  on: string,
  name: string,
  port: number,
  tags: string[],
  protocol: "tcp" | "udp" = "tcp",
): MeshFoundService => ({ node: node(on), name, port, protocol, tags });

const SERVICES = [
  service("central", "sync", 80, ["tamanu", "sync"]),
  service("central", "web", 443, ["tamanu"]),
  service("clinic", "sync", 81, ["tamanu", "sync"], "udp"),
];
const old = node("old", { dormant: true });
const phones = ["a", "b", "c"].map((id) => node(id, { node_type: "device_member" }));

/** The services as the server finds them, with these left unasked. */
function show(found: Partial<MeshFound> = {}) {
  const { request } = renderWithSession(<FindServices />, {
    fixtures: {
      [FIND]: (params: unknown) => ({
        services: SERVICES,
        not_asked: [],
        not_asked_unlisted: 0,
        devices: (params as { devices: boolean }).devices,
        ...found,
      }),
    },
  });
  return request;
}

const rows = async () => {
  const table = await screen.findByRole("table", { name: "Services" });
  return within(table)
    .getAllByRole("row")
    .slice(1)
    .map((row) => within(row).getAllByRole("cell").map((cell) => cell.textContent));
};
const ports = async () => (await rows()).map(([, , port]) => port);
async function pick(field: string, option: string) {
  const input = screen.getByRole("combobox", { name: field });
  fireEvent.mouseDown(input);
  fireEvent.click(await screen.findByRole("option", { name: option }));
  await waitFor(() => expect(screen.queryByRole("listbox")).toBeNull());
}

// spec: UI#finding-services
describe("FindServices", () => {
  it("begins with everything that the hosts offer", async () => {
    const request = show();
    expect(await rows()).toEqual([
      ["The centralcentral.mesh.internal", "sync", "80/tcp", "tamanusync"],
      ["The centralcentral.mesh.internal", "web", "443/tcp", "tamanu"],
      ["The clinicclinic.mesh.internal", "sync", "81/udp", "tamanusync"],
    ]);
    expect(request).toHaveBeenCalledExactlyOnceWith(FIND, { devices: false });
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("narrows by name, tags and protocol without asking again", async () => {
    const request = show();
    await rows();
    await pick("Name", "sync");
    expect(await ports()).toEqual(["80/tcp", "81/udp"]);
    await pick("Protocol", "udp");
    expect(await ports()).toEqual(["81/udp"]);
    fireEvent.click(screen.getByTitle("Clear"));
    await pick("Protocol", "Any");
    await pick("Tags", "tamanu");
    expect(await ports()).toEqual(["80/tcp", "443/tcp", "81/udp"]);
    await pick("Tags", "sync");
    expect(await ports()).toEqual(["80/tcp", "81/udp"]);
    expect(request).toHaveBeenCalledTimes(1);
  });

  it("shows a service that is offered twice as two rows, and narrows past both", async () => {
    const errors = vi.spyOn(console, "error");
    const twice = () => service("central", "web", 443, []);
    show({ services: [twice(), twice(), SERVICES[2]] });
    expect(await ports()).toEqual(["443/tcp", "443/tcp", "81/udp"]);
    await pick("Protocol", "udp");
    expect(await ports()).toEqual(["81/udp"]);
    expect(errors.mock.calls.flat().join("\n")).not.toContain("same key");
    errors.mockRestore();
  });

  it("asks devices once they are included, and everyone again on refresh", async () => {
    const request = show();
    await rows();
    fireEvent.click(screen.getByRole("checkbox", { name: "Include devices" }));
    await waitFor(() => expect(request).toHaveBeenLastCalledWith(FIND, { devices: true }));
    await waitFor(() => expect(screen.queryByRole("progressbar")).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(request).toHaveBeenCalledTimes(3));
  });

  it("names the few nodes that could not be asked, whatever is found", async () => {
    show({ not_asked: [node("branch"), old] });
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toBe("The branch and The old (dormant) could not be asked.");
    await pick("Name", "web");
    expect(screen.getByRole("alert")).toBe(alert);
  });

  it("counts many, and lists them with their mesh names", async () => {
    show({ not_asked: [old, node("bare", { description: null, dormant: true }), ...phones] });
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toBe("5 nodes could not be asked.");
    expect(screen.queryByRole("list")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show the nodes that could not be asked" }));
    const list = screen.getByRole("list", { name: "Nodes that could not be asked" });
    expect(list.closest('[role="alert"]')).toBeNull();
    expect(screen.getByRole("alert")).toBe(alert);
    expect(alert.textContent).toBe("5 nodes could not be asked.");
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((one) => one.textContent),
    ).toEqual([
      "The old (dormant)old.mesh.internal",
      "bare.mesh.internal (dormant)",
      "The aa.mesh.internal",
      "The bb.mesh.internal",
      "The cc.mesh.internal",
    ]);
    fireEvent.click(screen.getByRole("button", { name: "Hide the nodes that could not be asked" }));
    expect(screen.queryAllByRole("listitem")).toEqual([]);
  });

  // spec: MSHM#long-lists
  it("counts the nodes that the server had no room to name", async () => {
    show({ not_asked: [old], not_asked_unlisted: 9000 });
    const said = `${(9001).toLocaleString()} nodes could not be asked.`;
    expect((await screen.findByRole("alert")).textContent).toBe(said);
    fireEvent.click(screen.getByRole("button", { name: "Show the nodes that could not be asked" }));
    expect(screen.getByText(`and ${(9000).toLocaleString()} more`)).toBeTruthy();
  });

  it.each([
    [{}, "No server offers such a service."],
    [{ devices: true }, "No node offers such a service."],
    [{ not_asked: [old] }, "No services found on the nodes that answered."],
  ])("claims no more than it knows when nothing is found: %j", async (found, said) => {
    show({ services: [], ...found });
    expect(await screen.findByText(said)).toBeTruthy();
    expect(screen.queryByRole("table")).toBeNull();
  });

  it("says why the mesh could not be searched", async () => {
    renderWithSession(<FindServices />, {
      fixtures: {
        [FIND]: { ok: false, error: { code: "mesh_unavailable", message: "it is starting" } },
      },
    });
    expect((await screen.findByRole("alert")).textContent).toContain("it is starting");
    expect(screen.queryByText(/No server offers/)).toBeNull();
  });
});
