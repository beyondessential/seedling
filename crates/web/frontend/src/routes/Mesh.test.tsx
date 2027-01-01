import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { nameOf } from "../components/mesh/nodes";
import { takenFrom } from "../components/mesh/ExposeDialog";
import type {
  MeshExposedService,
  MeshInvite,
  MeshNode,
  MeshNodeSummary,
  MeshNodeType,
  MeshRelayedPair,
  MeshRemoval,
  MeshReview,
  RunningMesh,
  StoppedMesh,
} from "../lib/types";
import { renderWithSession, type RenderWithSessionOptions } from "../test/harness";
import Mesh from "./Mesh";

const ago = (hours: number) => new Date(Date.now() - hours * 3_600_000 - 1000).toISOString();

const summary = (id: string, members: Partial<MeshNodeSummary> = {}): MeshNodeSummary => ({
  node_id: id,
  mesh_name: `${id}.mesh.internal`,
  description: null,
  node_type: "host_signer",
  dormant: false,
  ...members,
});
const relayedPair = (
  nodes: [MeshNodeSummary, MeshNodeSummary],
  members: Partial<MeshRelayedPair> = {},
): MeshRelayedPair => ({ nodes, use: "in_use", rate: 2_900_000, carried: 1_800_000_000, ...members });
const own = summary("own", { description: "Tamanu central" });
const node = (id: string, members: Partial<MeshNode> = {}): MeshNode => ({
  ...summary(id),
  mesh_address: "fd6d:6573:6800::1",
  route: "direct",
  last_connected_at: ago(1),
  last_heard_at: ago(1),
  admitted_by: own,
  admitted_by_revoked: false,
  addresses: [],
  addresses_left_out: [],
  unread: false,
  incompatible: false,
  relays: [],
  relays_unlisted: 0,
  ...members,
});

const status: RunningMesh = {
  state: "running",
  description: "Tamanu central",
  alone: false,
  node_type: "host_signer",
  identities: [
    {
      node_id: "own",
      mesh_name: "own.mesh.internal",
      mesh_address: "fd6d:6573:6800::2",
      node_type: "host_signer",
      primary: true,
    },
  ],
  addresses: [
    { address: "10.20.0.12:6374", learned: false, seen_at: null },
    { address: "203.0.113.40:6374", learned: true, seen_at: ago(1) },
  ],
  names: [],
  secret_behind: [],
  secret_behind_unlisted: 0,
  canopy_nodes: [],
  canopy_nodes_unlisted: 0,
  former_secrets: 0,
  secret_changed_at: ago(49),
  relaying: { enabled: true, limit: 10_000_000, rate: 3_400_000 },
};
const alone: RunningMesh = { ...status, alone: true };
const facility = node("facility", { description: "Facility C" });
const backup = node("backup", { description: "Backup central" });
const phone = node("phone", {
  description: "Front desk phone",
  node_type: "device_signer",
  route: "idle",
});
const invite = (node_type: MeshNodeType, expiresIn: number): MeshInvite => ({
  invite_id: "i",
  node_type,
  issued_at: ago(0),
  expires_at: ago(-expiresIn),
  held_for: null,
});
const tablet = summary("tablet", { description: "Ward tablet", node_type: "device_member" });

function show(
  of: (Partial<RunningMesh> | StoppedMesh) & {
    nodes?: MeshNode[];
    /** How many more the server left out. */
    more?: number;
    removals?: MeshRemoval[];
  } = {},
  fixtures: RenderWithSessionOptions["fixtures"] = {},
  safetyMode: RenderWithSessionOptions["safetyMode"] = "dangerous",
) {
  const { nodes = [backup, facility, phone], more = 0, removals = [], ...changes } = of;
  const { request } = renderWithSession(<Mesh />, {
    safetyMode,
    fixtures: {
      "/mesh/status": { ...status, ...changes },
      "/mesh/nodes/list": { nodes, unlisted: more },
      "/mesh/invites/list": [],
      "/mesh/removals/list": { removals, unlisted: 0 },
      "/mesh/relaying/list": [],
      ...fixtures,
    },
  });
  const sent = (method: string, params: unknown) =>
    waitFor(() => expect(request).toHaveBeenCalledWith(method, params));
  /** Opens a dialog that says something, and sees that the request goes only
   *  once its own button is pressed. */
  const confirms = async (
    [opener, said, confirm]: [string, RegExp, string],
    method: string,
    params: unknown,
  ) => {
    fireEvent.click(button(opener));
    expect(dialog().getByText(said)).toBeTruthy();
    expect(request).not.toHaveBeenCalledWith(method, expect.anything());
    press(confirm);
    await sent(method, params);
  };
  return { request, sent, confirms };
}

const button = (name: string | RegExp) => screen.getByRole("button", { name }) as HTMLButtonElement;
const rowOf = async (name: string) =>
  (await screen.findByText(name)).closest("tr") as HTMLElement;
const dialog = () => within(screen.getByRole("dialog"));
const press = (name: string) => fireEvent.click(dialog().getByRole("button", { name }));
const type = (label: string, value: string) =>
  fireEvent.change(dialog().getByLabelText(label), { target: { value } });
const closed = () => waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

// spec: UI#mesh
describe("Mesh", () => {
  it("shows the host's own node", async () => {
    show({ secret_behind: [facility], former_secrets: 1 });
    expect(await screen.findByText("own.mesh.internal")).toBeTruthy();
    expect(screen.getByText("Host signer")).toBeTruthy();
    expect(screen.getByText("Changed 2d ago, Facility C still has the old one")).toBeTruthy();
    expect(button("Drop old secret")).toBeTruthy();
  });

  // spec: MSHM#long-lists
  it("says how many more nodes there are than the server had room for", async () => {
    show({
      nodes: [backup, { ...facility, route: "relayed", relays: [backup], relays_unlisted: 2 }],
      more: 1234,
      secret_behind: [facility],
      secret_behind_unlisted: 40,
    });
    expect(await screen.findByText(`and ${(1234).toLocaleString()} more`)).toBeTruthy();
    expect(screen.getByText("via Backup central and 2 more")).toBeTruthy();
    expect(screen.getByText(/Facility C and 40 more still have the old one/)).toBeTruthy();
  });

  /** Nodes that are there only to be many. */
  const many = (count: number, changes: Partial<MeshNode> = {}) =>
    Array.from({ length: count }, (_, n) =>
      node(`n${n}`, { description: `Node ${n}`, ...changes }),
    );

  // spec: UI#mesh
  it("draws the first of a great many nodes, and the others once asked", async () => {
    show({
      nodes: [...many(450), phone],
      more: 7,
      secret_behind: many(150),
      secret_behind_unlisted: 1,
    });
    const hosts = await screen.findByRole("table", { name: "Host nodes" });
    const drawn = () => within(hosts).getAllByRole("row").length - 1;
    expect(drawn()).toBe(200);
    expect(screen.getByText("and 250 more")).toBeTruthy();
    expect(screen.getByText("and 7 more")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Show more: Device nodes" })).toBeNull();
    expect(screen.getByText(/, Node 99 and 51 more still have the old one/)).toBeTruthy();

    fireEvent.click(button("Show more: Host nodes"));
    expect(drawn()).toBe(400);
    expect(screen.getByText("and 50 more")).toBeTruthy();
    fireEvent.click(button("Show more: Host nodes"));
    expect(drawn()).toBe(450);
    expect(screen.queryByRole("button", { name: "Show more: Host nodes" })).toBeNull();
    expect(screen.getByText("and 7 more")).toBeTruthy();
  });

  it("draws all of a hundred servers at once", async () => {
    show({ nodes: many(100) });
    const hosts = await screen.findByRole("table", { name: "Host nodes" });
    expect(within(hosts).getAllByRole("row")).toHaveLength(101);
    expect(screen.queryByText(/^and .* more/)).toBeNull();
    expect(screen.queryByRole("button", { name: /^Show more/ })).toBeNull();
  });

  it("names the environment only where there is one", async () => {
    show({ canopy_nodes: [summary("canopy", { description: "Canopy production" })] });
    expect(await screen.findByText("Canopy production")).toBeTruthy();
  });

  it("tells hosts from devices, and one out of use from one out of reach", async () => {
    show({
      nodes: [backup, { ...facility, route: "none", last_connected_at: ago(72) }, phone],
    });
    const hosts = await screen.findByRole("table", { name: "Host nodes" });
    expect(screen.getByRole("heading", { level: 5, name: "Mesh" })).toBeTruthy();
    expect(screen.getByRole("heading", { level: 6, name: "Host nodes" })).toBeTruthy();
    expect(within(hosts).queryByText("Front desk phone")).toBeNull();
    const gone = await rowOf("Facility C");
    expect(gone.textContent).toContain("last connected 3d agounreachable");
    const devices = screen.getByRole("table", { name: "Device nodes" });
    expect(devices.textContent).toContain("idlelast connected 1h ago");
    expect(devices.textContent).not.toContain("unreachable");
  });

  it("shows a node that another version keeps apart as that, and not as unreachable", async () => {
    const display = node("display", {
      description: "Ward display",
      node_type: null,
      route: "none",
      unread: true,
    });
    show({ nodes: [{ ...facility, route: "none", incompatible: true }, display] });
    expect((await rowOf("Facility C")).textContent).toContain("incompatible version");
    const newer = screen.getByRole("table", { name: "Let in by a newer version" });
    expect(within(newer).getByText("Ward display")).toBeTruthy();
    expect(within(newer).getByRole("columnheader", { name: "Usable" })).toBeTruthy();
    expect(button("Remove Ward display…")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Addresses for Ward display…" })).toBeNull();
    expect(screen.queryByText("unreachable")).toBeNull();
  });

  it("does not call a never-connected incompatible node never reached", async () => {
    const never = { incompatible: true, last_connected_at: null };
    show({
      nodes: [
        { ...backup, ...never, route: "idle" },
        { ...facility, ...never, route: "none" },
      ],
    });
    expect((await rowOf("Backup central")).textContent).toContain("idleincompatible version");
    expect((await rowOf("Facility C")).textContent).toContain("incompatible version");
    expect(screen.queryByText("never reached")).toBeNull();
  });

  it("marks an incompatible version on a node that is idle or dormant", async () => {
    show({
      nodes: [
        { ...backup, route: "idle", incompatible: true },
        { ...facility, dormant: true, last_heard_at: ago(24 * 60), incompatible: true },
      ],
    });
    const idle = await rowOf("Backup central");
    expect(idle.textContent).toContain("idlelast connected 1h agoincompatible version");
    expect((await rowOf("Facility C")).textContent).toContain("60d agoincompatible version");
  });

  it("puts nodes not heard from apart, and marks what a lost signer let in", async () => {
    show({
      nodes: [
        { ...backup, admitted_by_revoked: true },
        { ...facility, dormant: true, last_heard_at: ago(24 * 60) },
      ],
    });
    const quiet = await screen.findByRole("table", { name: "Not heard from in 30 days" });
    expect(within(quiet).getByText("60d ago")).toBeTruthy();
    expect((await rowOf("Backup central")).textContent).toContain("since lost or stolen");
  });

  it("says when a dormant unread node was last heard from, and only for a dormant one", async () => {
    const unread = (id: string, description: string, members: Partial<MeshNode>) =>
      node(id, { description, node_type: null, route: "none", unread: true, ...members });
    show({
      nodes: [
        unread("lost", "Lost display", { dormant: true, last_heard_at: ago(24 * 60) }),
        unread("silent", "Silent display", { dormant: true, last_heard_at: null }),
        unread("ward", "Ward display", {}),
      ],
    });
    expect((await rowOf("Lost display")).textContent).toContain(
      "after this server is upgradedlast heard from 60d ago",
    );
    expect((await rowOf("Silent display")).textContent).toContain(
      "after this server is upgradednever heard from",
    );
    expect((await rowOf("Ward display")).textContent).not.toContain("heard from");
    expect(screen.queryByRole("table", { name: "Not heard from in 30 days" })).toBeNull();
  });

  it("offers a host in a mesh of one an invite and a ticket in place of the lists", async () => {
    show({ ...alone, nodes: [] });
    expect(await screen.findByText("Invite another node")).toBeTruthy();
    expect(screen.queryByRole("link", { name: "Find services" })).toBeNull();
    expect(button("New invite")).toBeTruthy();
    expect(button("Join").disabled).toBe(true);
    expect(screen.queryByText("Stealth secret")).toBeNull();
    expect(screen.queryByRole("button", { name: "Leave" })).toBeNull();
    expect(screen.queryByRole("table")).toBeNull();
  });

  it("offers a host member nothing it may not do", async () => {
    show({ node_type: "host_member" });
    await rowOf("Backup central");
    for (const name of ["New invite", "Rotate"]) {
      expect(screen.queryByRole("button", { name })).toBeNull();
    }
  });

  it("changes nothing in read mode", async () => {
    show({}, {}, "read");
    await rowOf("Backup central");
    for (const name of ["New invite", "Rotate", "Leave", "Remove Backup central…"]) {
      expect(button(name).disabled).toBe(true);
    }
  });

  it("says why nothing can be shown, and discards what cannot be read once confirmed", async () => {
    const unreadable = { ...alone, state: "unreadable" as const, problem: "a.key: it is damaged" };
    const { request, confirms } = show(unreadable, { "/mesh/discard": {} });
    expect(await screen.findByText("a.key: it is damaged")).toBeTruthy();
    expect(screen.queryByText("This host")).toBeNull();
    expect(request).not.toHaveBeenCalledWith("/mesh/nodes/list", expect.anything());
    await confirms(["Discard", /as a new node/, "Discard"], "/mesh/discard", {});
  });

  it.each([
    ["unavailable", "The mesh process cannot be reached"],
    ["unusable", "This version of Seedling cannot use the host’s mesh state"],
  ] as const)("offers no discarding while it is %s, and says why", async (state, title) => {
    show({ state, problem: "what is wrong" });
    expect(await screen.findByText(title)).toBeTruthy();
    expect(screen.getByText("what is wrong")).toBeTruthy();
    expect(screen.queryByText("This host")).toBeNull();
    expect(screen.queryByRole("button", { name: "Discard" })).toBeNull();
  });
});

// spec: UI#mesh
describe("Relaying", () => {
  const pairs = [
    relayedPair([summary("a", { description: "Facility A" }), backup]),
    relayedPair([facility, summary("b", { description: "Facility B" })], {
      use: "backup",
      rate: 0,
      carried: 12_000_000,
    }),
  ];
  const relaying = (of: Partial<RunningMesh> = {}, fixtures = {}) =>
    show(of, { "/mesh/relaying/list": pairs, "/mesh/relaying/set": {}, ...fixtures });

  it("says how much of the limit is in use, and what is relayed for whom", async () => {
    relaying();
    expect(await screen.findByText("On, 3.4 of 10 Mbit/s in use")).toBeTruthy();
    const table = await screen.findByRole("table", { name: "Relaying for" });
    const inUse = within(table).getByText("Facility A ↔ Backup central").closest("tr")!;
    expect(inUse.textContent).toContain("2.9 Mbit/s");
    expect(inUse.textContent).toContain("1.7 GiB");
    const spare = within(table).getByText("Facility C ↔ Facility B").closest("tr")!;
    expect(spare.textContent).toContain("backup");
    expect(spare.textContent).not.toContain("0 bit/s");
  });

  it("gives the rate on its own where nothing holds it back", async () => {
    relaying({ relaying: { enabled: true, limit: null, rate: 3_400_000 } });
    expect(await screen.findByText("On, 3.4 Mbit/s in use")).toBeTruthy();
  });

  it("names the relays a node is reached through", async () => {
    show({ nodes: [{ ...facility, route: "relayed", relays: [backup] }] });
    expect((await rowOf("Facility C")).textContent).toContain("via Backup central");
  });

  it("sets a limit in megabits, and takes one away", async () => {
    const { request, sent } = relaying();
    await screen.findByText("On, 3.4 of 10 Mbit/s in use");
    fireEvent.click(button("Edit relaying"));
    expect((dialog().getByLabelText("Limit (Mbit/s)") as HTMLInputElement).value).toBe("10");
    type("Limit (Mbit/s)", "half");
    expect((dialog().getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
    expect(request).not.toHaveBeenCalledWith("/mesh/relaying/set", expect.anything());
    type("Limit (Mbit/s)", "2.5");
    press("Save");
    await sent("/mesh/relaying/set", { limit: 2_500_000 });
    await closed();

    fireEvent.click(button("Edit relaying"));
    type("Limit (Mbit/s)", "  ");
    press("Save");
    await sent("/mesh/relaying/set", { limit: null });
  });

  it("says who is cut off before relaying is turned off", async () => {
    const { request, sent } = relaying();
    await screen.findByText("On, 3.4 of 10 Mbit/s in use");
    fireEvent.click(button("Edit relaying"));
    press("Turn off");
    expect(dialog().getByText(/no other path is cut off/)).toBeTruthy();
    expect(dialog().getByText("Facility A ↔ Backup central")).toBeTruthy();
    expect(request).not.toHaveBeenCalledWith("/mesh/relaying/set", expect.anything());
    press("Turn off");
    await sent("/mesh/relaying/set", { enabled: false });
    await closed();
  });

  // spec: MSHM#setting-how-the-host-relays
  it("does not offer to turn relaying off while who is relayed for is unread", async () => {
    const failed = { ok: false, error: { code: "internal", message: "boom" } };
    const { request } = relaying({}, { "/mesh/relaying/list": failed });
    await screen.findByText(/boom/);
    fireEvent.click(button("Edit relaying"));
    press("Turn off");
    const warning = dialog().getByText(/Could not tell which nodes/);
    expect(warning.textContent).toContain("cannot be turned off until");
    expect(warning.getAttribute("aria-live")).toBe("polite");
    expect(dialog().queryByText(/No nodes are using/)).toBeNull();
    expect(
      (dialog().getByRole("button", { name: "Turn off" }) as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(request).not.toHaveBeenCalledWith("/mesh/relaying/set", expect.anything());
  });

  // spec: MSHM#setting-how-the-host-relays
  it("does not go on trusting a list once a later read of it has failed", async () => {
    const failed = { ok: false, error: { code: "internal", message: "boom" } };
    let reads = 0;
    relaying({}, { "/mesh/relaying/list": () => (reads++ === 0 ? pairs : failed) });
    await screen.findByRole("table", { name: "Relaying for" });
    await waitFor(() => expect(button("Refresh").disabled).toBe(false));
    fireEvent.click(button("Refresh"));
    await screen.findByText(/boom/);
    expect(screen.queryByRole("table", { name: "Relaying for" })).toBeNull();
    fireEvent.click(button("Edit relaying"));
    press("Turn off");
    expect(dialog().getByText(/Could not tell which nodes/)).toBeTruthy();
    expect(
      (dialog().getByRole("button", { name: "Turn off" }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });

  // spec: MSHM#setting-how-the-host-relays
  it("says the list is being read, and then what it holds", async () => {
    let answer: (list: MeshRelayedPair[]) => void = () => undefined;
    const read = new Promise<MeshRelayedPair[]>((resolve) => (answer = resolve));
    const { request } = relaying();
    const usual = request.getMockImplementation()!;
    request.mockImplementation(async (method, params) =>
      method === "/mesh/relaying/list" ? { ok: true, value: await read } : usual(method, params),
    );
    await screen.findByText("On, 3.4 of 10 Mbit/s in use");
    fireEvent.click(button("Edit relaying"));
    press("Turn off");
    const off = () =>
      (dialog().getByRole("button", { name: "Turn off" }) as HTMLButtonElement).disabled;
    const warning = dialog().getByText(/Reading which nodes/);
    expect(warning.getAttribute("aria-live")).toBe("polite");
    expect(dialog().queryByText(/Could not tell/)).toBeNull();
    expect(off()).toBe(true);
    await act(async () => answer(pairs));
    expect(warning.textContent).toMatch(/no other path is cut off/);
    expect(off()).toBe(false);
  });

  it("says what a limit must be while what is typed is not one", async () => {
    relaying();
    await screen.findByText("On, 3.4 of 10 Mbit/s in use");
    fireEvent.click(button("Edit relaying"));
    expect(dialog().getByText("Empty for no limit")).toBeTruthy();
    type("Limit (Mbit/s)", "0");
    expect(dialog().getByText("A number above 0, or empty for no limit")).toBeTruthy();
  });

  it("takes focus to the question and its warning when asked to turn relaying off", async () => {
    relaying();
    await screen.findByText("On, 3.4 of 10 Mbit/s in use");
    fireEvent.click(button("Edit relaying"));
    press("Turn off");
    const asked = dialog().getByRole("group", { name: "Turn relaying off?" });
    expect(document.activeElement).toBe(asked);
    const warning = dialog().getByText(/no other path is cut off/);
    expect(asked.getAttribute("aria-describedby")).toBe(warning.id);
  });

  it("leaves relaying on where turning it off is cancelled", async () => {
    const { request } = relaying();
    await screen.findByText("On, 3.4 of 10 Mbit/s in use");
    fireEvent.click(button("Edit relaying"));
    press("Turn off");
    press("Cancel");
    await closed();
    expect(request).not.toHaveBeenCalledWith("/mesh/relaying/set", expect.anything());
    expect(screen.getByText("On, 3.4 of 10 Mbit/s in use")).toBeTruthy();
  });

  it("keeps turning relaying off behind dangerous mode, where a limit is not", async () => {
    show({}, { "/mesh/relaying/list": pairs, "/mesh/relaying/set": {} }, "write");
    await screen.findByText("On, 3.4 of 10 Mbit/s in use");
    fireEvent.click(button("Edit relaying"));
    const can = (name: string) =>
      !(dialog().getByRole("button", { name }) as HTMLButtonElement).disabled;
    expect(can("Save")).toBe(true);
    expect(can("Turn off")).toBe(false);
  });

  it("moves focus to the row's new control once relaying is turned on or off", async () => {
    let enabled = false;
    relaying(
      {},
      {
        "/mesh/status": () => ({ ...status, relaying: { enabled, limit: null, rate: 0 } }),
        "/mesh/relaying/set": (params: unknown) => {
          enabled = (params as { enabled: boolean }).enabled;
          return {};
        },
      },
    );
    await screen.findByText("Off");
    button("Turn on").focus();
    fireEvent.click(button("Turn on"));
    await waitFor(() => expect(document.activeElement).toBe(button("Edit relaying")));

    fireEvent.click(button("Edit relaying"));
    press("Turn off");
    press("Turn off");
    await waitFor(() => expect(document.activeElement).toBe(button("Turn on")));
  });

  it("turns relaying back on from the row that says it is off", async () => {
    const { sent } = relaying({ relaying: { enabled: false, limit: null, rate: 0 } });
    expect(await screen.findByText("Off")).toBeTruthy();
    fireEvent.click(button("Turn on"));
    await sent("/mesh/relaying/set", { enabled: true });
  });
});

// spec: UI#mesh
describe("Mesh invites", () => {
  it("creates a ticket and shows it only until it is closed", async () => {
    const { request } = show(
      {},
      {
        "/mesh/invites/issue": {
          ...invite("host_member", 24 * 7),
          ticket: "seedling-ticket-1.abc",
        },
      },
    );
    await rowOf("Backup central");
    fireEvent.click(button("New invite"));
    expect(dialog().getByText("203.0.113.40:6374")).toBeTruthy();
    expect(dialog().getByText("seen by other nodes")).toBeTruthy();
    expect(dialog().queryByText(/device/i)).toBeNull();
    fireEvent.click(dialog().getByRole("radio", { name: "Host member" }));
    type("Add an address or name", "central.example.org");
    fireEvent.click(dialog().getByLabelText("in 7 days"));
    press("Create ticket");
    expect(await screen.findByDisplayValue("seedling-ticket-1.abc")).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/mesh/invites/issue", {
      node_type: "host_member",
      addresses: ["central.example.org"],
      days: 7,
    });
    expect(dialog().getByText(/Mesh page within 7 days/)).toBeTruthy();
    press("Close");
    await waitFor(() => expect(screen.queryByDisplayValue("seedling-ticket-1.abc")).toBeNull());
  });

  it("cancels an invite once that is confirmed", async () => {
    const { confirms } = show(
      {},
      { "/mesh/invites/list": [invite("host_signer", 21.5)], "/mesh/invites/cancel": {} },
    );
    expect(await screen.findByText("in 21h")).toBeTruthy();
    await confirms(
      ["Cancel invite", /no longer lets anyone in/, "Cancel invite"],
      "/mesh/invites/cancel",
      { invite_id: "i" },
    );
  });
});

// spec: UI#a-host-nodes-addresses
// spec: MSHM#setting-a-peers-addresses
describe("A host node's addresses", () => {
  const leftOut: MeshNode["addresses_left_out"] = [
    { address: "100.64.0.22", network: "tailscale" },
    { address: "192.168.20.4", network: "tailscale" },
  ];
  const marked = node("warehouse", {
    description: "Warehouse",
    route: "none",
    addresses: ["10.40.0.9"],
    addresses_left_out: leftOut,
  });
  const SET = "/mesh/nodes/addresses";
  const open = async (of: MeshNode, fixtures: Record<string, unknown> = { [SET]: {} }) => {
    const shown = show({ nodes: [of] }, fixtures, "write");
    await rowOf(nameOf(of));
    fireEvent.click(button(`Addresses for ${nameOf(of)}…`));
    return shown;
  };

  it("sends the whole list when one is added or taken away", async () => {
    const { sent } = await open({ ...marked, addresses: ["10.40.0.9", "clinic.example:7000"] });
    expect(dialog().getByText(/tries these for Warehouse whatever route/)).toBeTruthy();
    press("Take away 10.40.0.9");
    expect(dialog().queryByText("10.40.0.9")).toBeNull();
    expect(document.activeElement).toBe(dialog().getByLabelText("Add an address or name"));
    type("Add an address or name", "[2001:db8::9]:6400, warehouse.example");
    press("Save");
    const addresses = ["clinic.example:7000", "[2001:db8::9]:6400", "warehouse.example"];
    await sent(SET, { node: "warehouse", addresses });
    await closed();
  });

  it("marks a host whose addresses are left out, and adds one that is chosen", async () => {
    const { sent } = show({ nodes: [marked, facility] }, { [SET]: {} }, "write");
    const mark = "not tried over Tailscale";
    expect((await rowOf("Warehouse")).textContent).toContain(mark);
    expect((await rowOf("Warehouse")).textContent).not.toContain("containers");
    expect((await rowOf("Facility C")).textContent).not.toContain(mark);
    fireEvent.click(button("Add address for Warehouse…"));
    press("Add 100.64.0.22");
    expect(dialog().getByRole("button", { name: "Take away 100.64.0.22" })).toBeTruthy();
    expect(dialog().queryByRole("button", { name: "Add 100.64.0.22" })).toBeNull();
    // Taken away again, it is still there to choose.
    press("Take away 100.64.0.22");
    press("Add 100.64.0.22");
    press("Save");
    await sent(SET, { node: "warehouse", addresses: ["10.40.0.9", "100.64.0.22"] });
    await closed();
  });

  it("offers no address that leads to the server's own containers", async () => {
    await open({
      ...marked,
      addresses_left_out: [{ address: "10.89.0.5", network: "containers" }],
    });
    const row = (await rowOf("Warehouse")).textContent;
    expect(row).toContain("address clashes with this server’s containers");
    expect(row).not.toContain("Tailscale");
    const group = dialog().getByRole("group", { name: /lead to this server’s own containers/ });
    expect(within(group).getByText("10.89.0.5")).toBeTruthy();
    expect(within(group).queryByRole("button")).toBeNull();
    expect(dialog().queryByRole("group", { name: /Tailscale/ })).toBeNull();
  });

  it("says why one was refused, and keeps what was entered", async () => {
    const message = '"127.0.0.1" means nothing to another host';
    await open(marked, {
      [SET]: { ok: false, error: { code: "requirements_invalid", message } },
    });
    press("Add 192.168.20.4");
    type("Add an address or name", "127.0.0.1");
    press("Save");
    expect(await dialog().findByText(new RegExp(message))).toBeTruthy();
    expect(dialog().getByDisplayValue("127.0.0.1")).toBeTruthy();
    expect(dialog().getByRole("button", { name: "Take away 192.168.20.4" })).toBeTruthy();
  });

  it("can be set for a dormant host and not for a device", async () => {
    show({ nodes: [{ ...marked, dormant: true }, facility, phone] }, {}, "write");
    const quiet = await screen.findByRole("table", { name: "Not heard from in 30 days" });
    expect(within(quiet).getByRole("button", { name: "Add address for Warehouse…" })).toBeTruthy();
    expect(within(quiet).getByRole("button", { name: "Addresses for Warehouse…" })).toBeTruthy();
    expect(button("Addresses for Facility C…")).toBeTruthy();
    expect(button("Remove Front desk phone…")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Addresses for Front desk phone…" })).toBeNull();
  });

  it("cannot be set in read mode", async () => {
    show({ nodes: [marked] }, {}, "read");
    await rowOf("Warehouse");
    expect(button("Addresses for Warehouse…").disabled).toBe(true);
    expect(button("Add address for Warehouse…").disabled).toBe(true);
  });
});

const whole = { hosts_unlisted: 0, removed_unlisted: 0 };

// spec: UI#mesh
// spec: MSHM#joining
describe("Joining", () => {
  it("asks about the servers that come with the other one before it joins them", async () => {
    const { request } = show(
      {},
      {
        "/mesh/join": (params: unknown) => {
          const { confirmed } = params as { confirmed: string[] };
          const outcome = confirmed.length > 0 ? "joined" : "unconfirmed";
          return { outcome, node: backup, hosts: [facility], devices: 2, removed: [], ...whole };
        },
      },
    );
    await rowOf("Backup central");
    fireEvent.click(button("Join with a ticket"));
    type("Ticket", " ticket\n");
    press("Join");
    expect(await screen.findByText("Join Backup central?")).toBeTruthy();
    expect(dialog().getByText("Facility C")).toBeTruthy();
    expect(dialog().getByText("2 devices come with them.")).toBeTruthy();
    press("Join");
    expect(await screen.findByText("Joined")).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/mesh/join", {
      ticket: "ticket",
      confirmed: ["facility"],
    });
  });

  it("asks about all of the servers that come with the other one, over several answers", async () => {
    const { sent } = show(
      {},
      {
        "/mesh/join": (params: unknown) => {
          const { confirmed } = params as { confirmed: string[] };
          const hosts = confirmed.includes("facility") ? [backup] : [facility];
          const outcome = confirmed.length > 1 ? "joined" : "unconfirmed";
          return { outcome, node: backup, devices: 0, removed: [], hosts, ...whole, hosts_unlisted: 1 };
        },
      },
    );
    await rowOf("Backup central");
    fireEvent.click(button("Join with a ticket"));
    type("Ticket", "ticket");
    press("Join");
    expect(await screen.findByText("Join Backup central?")).toBeTruthy();
    expect(dialog().getByText("and 1 more")).toBeTruthy();
    press("Show the rest");
    await waitFor(() => expect(dialog().queryByText("Facility C")).toBeNull());
    press("Join");
    await sent("/mesh/join", { ticket: "ticket", confirmed: ["facility", "backup"] });
  });

  it("goes on showing what was removed once the page has changed", async () => {
    let joined = false;
    show(
      {},
      {
        "/mesh/status": () => (joined ? status : alone),
        "/mesh/nodes/list": () => ({ nodes: joined ? [backup] : [], unlisted: 0 }),
        "/mesh/join": () => {
          joined = true;
          return { outcome: "joined", node: backup, hosts: [], devices: 0, removed: [facility], ...whole };
        },
      },
    );
    fireEvent.change(await screen.findByLabelText("Ticket"), { target: { value: "ticket" } });
    fireEvent.click(button("Join"));
    expect(await screen.findByText(/had removed these/)).toBeTruthy();
    expect(await screen.findByRole("table", { name: "Host nodes", hidden: true })).toBeTruthy();
    expect(dialog().getByText("Facility C")).toBeTruthy();
    press("Close");
    await closed();
  });

  it("forgets a ticket that was typed and not used", async () => {
    let left = false;
    const { confirms } = show(
      {},
      {
        "/mesh/status": () => (left ? alone : status),
        "/mesh/leave": () => {
          left = true;
          return { told: [], told_unlisted: 0 };
        },
      },
    );
    await rowOf("Backup central");
    fireEvent.click(button("Join with a ticket"));
    type("Ticket", "ticket");
    press("Cancel");
    await closed();
    await confirms(["Leave", /cut off from the whole mesh/, "Leave"], "/mesh/leave", {});
    const ticket = (await screen.findByLabelText("Ticket")) as HTMLInputElement;
    expect(ticket.value).toBe("");
  });
});

const pending: MeshRemoval = {
  node: facility,
  state: "pending",
  signers: [backup],
  signers_unlisted: 0,
  reason: "revoked",
  keep: ["tablet"],
  undo: [],
  choices_unlisted: 0,
};

/** Reviews as a host does: a node is kept, or a removal undone, where asked. */
function reviewed(params: unknown): MeshReview {
  const { reason, keep, undo } = params as { reason?: string; keep: string[]; undo: string[] };
  const revoked = reason === "revoked";
  const lost = summary("lost", { description: "Pharmacy tablet", node_type: "device_member" });
  return {
    review: JSON.stringify(params),
    node: phone,
    node_is_unread: false,
    unread: [],
    unread_unlisted: 0,
    admitted_unlisted: 0,
    removed_unlisted: 0,
    admitted: revoked
      ? [{ ...tablet, admitted_by: phone, kept: keep.includes("tablet") }]
      : [],
    removed: revoked
      ? [{ ...lost, removed_by: phone, undone: undo.includes("lost"), trusted_after: true }]
      : [],
  };
}

// spec: UI#mesh
describe("Removing", () => {
  it("has the operator choose what became of a signer, and shows what follows", async () => {
    const { request, sent } = show(
      {},
      { "/mesh/removals/review": reviewed, "/mesh/removals/add": {} },
    );
    await rowOf("Front desk phone");
    fireEvent.click(button("Remove Front desk phone…"));
    expect(dialog().getByText(/cut off from the whole mesh/)).toBeTruthy();
    for (const radio of dialog().getAllByRole("radio")) {
      expect((radio as HTMLInputElement).checked).toBe(false);
    }
    const remove = dialog().getByRole("button", { name: "Remove" }) as HTMLButtonElement;
    expect(remove.disabled).toBe(true);

    const lost = dialog().getByRole("radio", { name: "Lost or stolen" });
    const detail = document.getElementById(lost.getAttribute("aria-describedby") ?? "");
    expect(detail?.textContent).toBe("choose which of the nodes it let in stay");
    expect(dialog().queryByText(/If you choose neither/)).toBeNull();

    fireEvent.click(lost);
    const letIn = await screen.findByRole("table", { name: "Nodes it let in" });
    expect(within(letIn).getByText("removed")).toBeTruthy();
    // Each list is a section of the dialog, under its title.
    for (const [level, name] of [
      [2, "Remove Front desk phone?"],
      [3, "Nodes it let in"],
      [3, "Nodes it removed"],
    ] as const) {
      expect(dialog().getByRole("heading", { level, name })).toBeTruthy();
    }
    press("Keep all");
    expect(await within(letIn).findByText("stays")).toBeTruthy();
    press("Undo the removal of Pharmacy tablet");
    expect(await dialog().findByText("comes back")).toBeTruthy();

    expect(request).not.toHaveBeenCalledWith("/mesh/removals/add", expect.anything());
    fireEvent.click(remove);
    const choices = { node: "phone", reason: "revoked", keep: ["tablet"], undo: ["lost"] };
    await sent("/mesh/removals/add", { ...choices, review: JSON.stringify(choices) });
    await closed();
  });

  // spec: MSHM#long-lists
  it("says what becomes of the nodes that the server had no room for", async () => {
    const { sent } = show(
      {},
      {
        "/mesh/removals/review": (params: unknown) => ({
          ...reviewed(params),
          admitted_unlisted: 1234,
          removed_unlisted: 2,
        }),
      },
    );
    await rowOf("Front desk phone");
    fireEvent.click(button("Remove Front desk phone…"));
    fireEvent.click(dialog().getByRole("radio", { name: "Lost or stolen" }));
    const left = `and ${(1234).toLocaleString()} more, removed`;
    expect(await dialog().findByText(left)).toBeTruthy();
    expect(dialog().getByText("and 2 more, staying removed")).toBeTruthy();
    expect(dialog().queryByRole("button", { name: "Keep all" })).toBeNull();
    press("Keep these");
    await sent("/mesh/removals/review", {
      node: "phone",
      reason: "revoked",
      keep: ["tablet"],
      undo: [],
    });
    expect(await dialog().findByText("stays")).toBeTruthy();
    expect(dialog().getByText(left)).toBeTruthy();
  });

  // spec: UI#mesh
  it("has all the nodes chosen only where the server listed them all", async () => {
    const ids = Array.from({ length: 300 }, (_, n) => `n${n}`);
    let unlisted = 0;
    const { sent } = show(
      {},
      {
        "/mesh/removals/review": (params: unknown) => {
          const { keep } = params as { keep: string[] };
          return {
            ...reviewed(params),
            admitted: ids.map((id) => ({
              ...summary(id, { description: id, node_type: "device_member" }),
              admitted_by: phone,
              kept: keep.includes(id),
            })),
            admitted_unlisted: unlisted,
          };
        },
      },
    );
    const review = async () => {
      await rowOf("Front desk phone");
      fireEvent.click(button("Remove Front desk phone…"));
      fireEvent.click(dialog().getByRole("radio", { name: "Lost or stolen" }));
      const letIn = await dialog().findByRole("table", { name: "Nodes it let in" });
      expect(within(letIn).getAllByText("removed")).toHaveLength(200);
      return letIn;
    };
    const kept = (keep: string[]) =>
      sent("/mesh/removals/review", { node: "phone", reason: "revoked", keep, undo: [] });

    await review();
    expect(dialog().getByText("and 100 more, removed")).toBeTruthy();
    press("Keep all");
    await kept(ids);
    expect(await dialog().findByText("and 100 more")).toBeTruthy();
    press("Cancel");
    await closed();

    unlisted = 5;
    const letIn = await review();
    expect(dialog().getByText("and 105 more, removed")).toBeTruthy();
    press("Keep these");
    await kept(ids.slice(0, 200));
    expect(await within(letIn).findAllByText("stays")).toHaveLength(200);
    expect(dialog().getByText("and 105 more, removed")).toBeTruthy();
    press("Show more: Nodes it let in");
    expect(within(letIn).getAllByText("removed")).toHaveLength(100);
    expect(dialog().getByText("and 5 more, removed")).toBeTruthy();
  });

  // spec: MSHM#listing-removals
  it("goes on with what another server chose that is not listed", async () => {
    const { sent } = show(
      {
        removals: [{ ...pending, keep: ["tablet", "x"], undo: ["y"], choices_unlisted: 3 }],
      },
      {
        "/mesh/removals/review": (params: unknown) => ({
          ...reviewed(params),
          admitted_unlisted: 5,
          removed_unlisted: 1,
        }),
      },
    );
    await rowOf("Backup central");
    fireEvent.click(button("Remove…"));
    expect(dialog().getByText(/^Backup central kept or brought back 3 more/)).toBeTruthy();
    expect(await dialog().findByText("and 4 more, removed")).toBeTruthy();
    expect(dialog().getAllByText("and 1 more")).toHaveLength(2);
    press("Remove Ward tablet");
    await sent("/mesh/removals/review", {
      node: "facility",
      reason: "revoked",
      keep: ["x"],
      undo: ["y"],
    });
  });

  it("lists the nodes that only a newer version can read", async () => {
    const display = summary("display", { description: "Ward display", node_type: null });
    show(
      {},
      {
        "/mesh/removals/review": (params: unknown) => ({
          ...reviewed(params),
          unread: [display],
        }),
      },
    );
    await rowOf("Front desk phone");
    fireEvent.click(button("Remove Front desk phone…"));
    fireEvent.click(dialog().getByRole("radio", { name: "Replaced or returned" }));
    const newer = await screen.findByRole("table", {
      name: "Nodes it let in with a newer version",
    });
    expect(within(newer).getByText("Ward display")).toBeTruthy();
    expect(within(newer).getByText(/or takes it over/)).toBeTruthy();
    expect(within(newer).getAllByRole("columnheader")).toHaveLength(2);
    expect(within(newer).getAllByRole("cell")).toHaveLength(2);
    fireEvent.click(dialog().getByRole("radio", { name: "Lost or stolen" }));
    await waitFor(() => expect(within(newer).queryByText(/or takes it over/)).toBeNull());
  });

  it("says what choosing no reason means for a node of an unknown type", async () => {
    show(
      { nodes: [node("display", { description: "Ward display", node_type: null })] },
      { "/mesh/removals/review": reviewed },
    );
    await rowOf("Ward display");
    fireEvent.click(button("Remove Ward display…"));
    const said = dialog().getByText("If you choose neither, it counts as lost or stolen.");
    const group = dialog().getByRole("radiogroup");
    expect(group.getAttribute("aria-describedby")).toBe(said.id);
  });

  // spec: MTRU#retired-and-revoked-signers
  it("says that a newer server can settle what a node did that cannot be read here", async () => {
    const signer = { description: "Ward display", node_type: "device_signer", unread: true } as const;
    show(
      { nodes: [node("unknown", { unread: true, node_type: null }), node("display", signer), phone] },
      {
        "/mesh/removals/review": (params: unknown) => ({
          ...reviewed(params),
          node_is_unread: (params as { node: string }).node !== "phone",
        }),
      },
    );
    const said = /^What it let in and removed isn’t settled here\. A server on a newer version/;
    const removes = async (name: string) => {
      await rowOf(name);
      fireEvent.click(button(`Remove ${name}…`));
    };
    const choose = async (name: string, reason: string) => {
      fireEvent.click(dialog().getByRole("radio", { name }));
      await waitFor(() => {
        const review = dialog().getByRole("radio", { name }) as HTMLInputElement;
        expect(review.checked && !review.disabled, reason).toBe(true);
      });
    };
    for (const name of ["Ward display", "unknown.mesh.internal"]) {
      await removes(name);
      await choose("Lost or stolen", name);
      expect(dialog().getByText(said)).toBeTruthy();
      await choose("Replaced or returned", name);
      expect(dialog().queryByText(said)).toBeNull();
      press("Cancel");
      await closed();
    }
    await removes("Front desk phone");
    await choose("Lost or stolen", "phone");
    expect(dialog().queryByText(said)).toBeNull();
  });

  it("says that a server is cut off elsewhere only as its operators confirm", async () => {
    show();
    await rowOf("Facility C");
    fireEvent.click(button("Remove Facility C…"));
    expect(dialog().getByText(/once its own operator confirms/)).toBeTruthy();
  });

  it("has the operator look again when the mesh has changed since", async () => {
    let version = 0;
    show(
      { nodes: [node("member", { node_type: "host_member" })] },
      {
        "/mesh/removals/review": () => ({
          ...reviewed({ keep: [], undo: [] }),
          review: `${version}`,
        }),
        "/mesh/removals/add": () => {
          version = 1;
          return { ok: false, error: { code: "requirements_invalid", message: "stale" } };
        },
      },
    );
    await rowOf("member.mesh.internal");
    fireEvent.click(button("Remove member.mesh.internal…"));
    const remove = dialog().getByRole("button", { name: "Remove" }) as HTMLButtonElement;
    await waitFor(() => expect(remove.disabled).toBe(false));
    fireEvent.click(remove);
    expect(await dialog().findByText(/the mesh has changed/)).toBeTruthy();
    expect(dialog().queryByText(/stale/)).toBeNull();
  });

  // spec: MTRU#removing-a-host-node
  it("asks about another server's removal, starting from what was chosen there", async () => {
    const { sent } = show(
      { removals: [pending] },
      { "/mesh/removals/review": reviewed, "/mesh/removals/dismiss": {} },
    );
    expect(await screen.findByText("Backup central has removed Facility C.")).toBeTruthy();
    fireEvent.click(button("Remove…"));
    await sent("/mesh/removals/review", {
      node: "facility",
      reason: "revoked",
      keep: ["tablet"],
      undo: [],
    });
    press("Cancel");
    await closed();
    fireEvent.click(button("Keep it"));
    await sent("/mesh/removals/dismiss", { node: "facility" });
  });
});

// spec: MSHM#leaving
describe("Leaving", () => {
  it.each([
    [[backup], /Backup central knows that this server has left/],
    [[], /none could be reached/],
    [null, /another machine uses the same identity/],
  ])("says who heard: %#", async (told, said) => {
    const { confirms } = show({}, { "/mesh/leave": { told, told_unlisted: 0 } });
    await rowOf("Backup central");
    await confirms(["Leave", /cut off from the whole mesh/, "Leave"], "/mesh/leave", {});
    expect(await screen.findByText(said)).toBeTruthy();
    expect(screen.queryByText(/remove it/i)).toBeNull();
  });

  it("stays open with what was wrong when refused, and opens the next time without it", async () => {
    const { request, confirms } = show(
      {},
      { "/mesh/leave": { ok: false, error: { code: "internal", message: "disk full" } } },
    );
    await rowOf("Backup central");
    const before = request.mock.calls.length;
    await confirms(["Leave", /cut off from the whole mesh/, "Leave"], "/mesh/leave", {});
    expect(await dialog().findByText(/disk full/)).toBeTruthy();
    expect(request).toHaveBeenCalledTimes(before + 1);
    press("Cancel");
    await closed();
    fireEvent.click(button("Leave"));
    expect(dialog().getByText(/cut off from the whole mesh/)).toBeTruthy();
    expect(dialog().queryByText(/disk full/)).toBeNull();
  });
});

// spec: UI#mesh
describe("The host's own settings", () => {
  it("sets the description and the DNS names", async () => {
    const { sent } = show({}, { "/mesh/describe": {}, "/mesh/names": {} });
    await rowOf("Backup central");
    fireEvent.click(button("Edit description"));
    type("Description", " ");
    press("Save");
    await sent("/mesh/describe", { description: null });
    await closed();
    fireEvent.click(button("Edit DNS names"));
    type("DNS names", "a.example\nb.example");
    press("Save");
    await sent("/mesh/names", { names: ["a.example", "b.example"] });
  });

  it("shows which nodes may lack the current secret before it drops the old one", async () => {
    const { confirms } = show(
      { secret_behind: [facility, backup], former_secrets: 1 },
      { "/mesh/secret/end-former": { ended: 1 } },
    );
    await rowOf("Backup central");
    const said = /Facility C and Backup central may not have the current one/;
    await confirms(["Drop old secret", said, "Drop"], "/mesh/secret/end-former", {});
  });

  // spec: MSHM#identities
  it("shows each other identity, and gives one up once confirmed", async () => {
    const other = { ...status.identities[0], node_id: "o", mesh_name: "o.mesh.internal", primary: false };
    const { sent, confirms } = show(
      { identities: [status.identities[0], other] },
      { "/mesh/identities/give-up": { told: [backup], told_unlisted: 0 }, "/mesh/identities/add": { node_id: "n" } },
    );
    expect(await screen.findByText("o.mesh.internal")).toBeTruthy();
    await confirms(["Give up", /stops working for good/, "Give up"], "/mesh/identities/give-up", {
      node_id: "o",
    });
    expect(await screen.findByText(/knows that this server gave an identity up/)).toBeTruthy();
    fireEvent.click(button("Add"));
    await sent("/mesh/identities/add", {});
  });

  // spec: MSHM#identities
  it("has a member add an identity with a ticket", async () => {
    const { sent } = show(
      { node_type: "host_member" },
      { "/mesh/identities/add": { node_id: "n" } },
    );
    await rowOf("Backup central");
    fireEvent.click(button("Add"));
    const add = dialog().getByRole("button", { name: "Add" }) as HTMLButtonElement;
    type("Ticket", " \n");
    expect(add.disabled).toBe(true);
    type("Ticket", " ticket\n");
    fireEvent.click(add);
    await sent("/mesh/identities/add", { ticket: "ticket" });
  });
});

const exposed = (members: Partial<MeshExposedService> = {}): MeshExposedService => ({
  name: "sync",
  port: 80,
  protocol: "tcp",
  tags: [],
  target: { kind: "app", app: "tamanu", service: "web" },
  target_port: 80,
  access: "nodes",
  nodes: [facility, backup],
  compression: true,
  target_missing: false,
  ...members,
});
const TARGETS = {
  "/services/exported/list": [
    {
      app: "tamanu",
      service_name: "web",
      http: true,
      ports: [{ port: 80, protocol: "tcp" }],
    },
    { app: "tamanu", service_name: "unbound", http: false, ports: [] },
  ],
  "/services/site/list": [
    {
      name: "clocks",
      created_at: ago(1),
      endpoints: [
        { service_port: 123, protocol: "udp", remote_host: "192.0.2.4", remote_port: 123 },
        { service_port: 80, protocol: "http", remote_host: "192.0.2.4", remote_port: 80 },
      ],
    },
    {
      name: "central",
      created_at: ago(1),
      endpoints: [
        {
          service_port: 80,
          protocol: "tcp",
          remote_host: "backup.mesh.internal",
          remote_port: 80,
          node_id: "backup",
        },
      ],
    },
  ],
};
const pick = async (field: string, option: string) => {
  fireEvent.mouseDown(await dialog().findByRole("combobox", { name: field }));
  fireEvent.click(await screen.findByRole("option", { name: option }));
};

// spec: UI#mesh
describe("Exposed services", () => {
  it("lists each with who can use it, and marks one whose target is missing", async () => {
    show(
      {},
      {
        "/mesh/services/list": [
          exposed(),
          exposed({
            name: "clock",
            port: 123,
            protocol: "udp",
            target: { kind: "site", name: "clocks" },
            target_port: 1123,
            access: "hosts",
            nodes: [],
            compression: null,
            target_missing: true,
          }),
          exposed({ name: "quiet", nodes: [], compression: false }),
        ],
      },
    );
    const cells = async (name: string) =>
      within(await rowOf(name))
        .getAllByRole("cell")
        .slice(0, 5)
        .map((cell) => cell.textContent);
    expect(await cells("sync")).toEqual([
      "sync",
      "80/tcp",
      "tamanu/web",
      "Facility C, Backup central",
      "Yes",
    ]);
    expect(await cells("clock")).toEqual([
      "clock",
      "123/udp",
      "clocks:1123not found",
      "Every server",
      "",
    ]);
    expect((await cells("quiet")).slice(3)).toEqual(["No node", "No"]);
  });

  // spec: UI#finding-services
  it("leads to where services are found while other nodes are in the mesh", async () => {
    show();
    const link = await screen.findByRole("link", { name: "Find services" });
    expect(link.getAttribute("href")).toBe("/mesh/services");
  });

  it("leads to the connection log, even where the node cannot be read", async () => {
    show({ ...alone, state: "unreadable", problem: "it is damaged" });
    const link = await screen.findByRole("link", { name: "Connection log" });
    expect(link.getAttribute("href")).toBe("/mesh/connections");
  });

  it("does not take a list it could not read for there being no services", async () => {
    show(
      {},
      { "/mesh/services/list": { ok: false, error: { code: "internal", message: "broken" } } },
    );
    expect(await screen.findByText(/broken/)).toBeTruthy();
    expect(screen.queryByText("No exposed services.")).toBeNull();
    expect(screen.getByRole("link", { name: "Connection log" })).toBeTruthy();
  });

  it("exposes a service to nobody but who is chosen, compressed", async () => {
    const { sent } = show({}, { ...TARGETS, "/mesh/services/list": [], "/mesh/services/expose": {} });
    expect(await screen.findByText("No exposed services.")).toBeTruthy();
    fireEvent.click(button("Expose"));
    await pick("Target", "tamanu/web");
    type("Name", "tamanu-sync");
    type("Tags", "sync, tamanu");
    for (const box of dialog().getAllByRole("checkbox", { name: /mesh.internal/ })) {
      expect((box as HTMLInputElement).checked).toBe(false);
    }
    fireEvent.click(dialog().getByRole("checkbox", { name: /Facility C/ }));
    press("Expose");
    await sent("/mesh/services/expose", {
      name: "tamanu-sync",
      port: 80,
      protocol: "tcp",
      target: { kind: "app", app: "tamanu", service: "web" },
      target_port: 80,
      tags: ["sync", "tamanu"],
      access: "nodes",
      nodes: ["facility"],
      compression: true,
    });
    await closed();
  });

  it("offers only targets that can be exposed, and no compression for udp", async () => {
    const { sent } = show({}, { ...TARGETS, "/mesh/services/list": [], "/mesh/services/expose": {} });
    await screen.findByText("No exposed services.");
    fireEvent.click(button("Expose"));
    fireEvent.mouseDown(await dialog().findByRole("combobox", { name: "Target" }));
    await screen.findByRole("option", { name: "tamanu/web" });
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual([
      "tamanu/web",
      "clocks",
    ]);
    fireEvent.click(screen.getByRole("option", { name: "clocks" }));
    await pick("Target port", "123/udp");
    expect(dialog().queryByRole("checkbox", { name: "Compress traffic" })).toBeNull();
    type("Name", "clock");
    type("Port", "1123");
    fireEvent.click(dialog().getByRole("radio", { name: /^Every node/ }));
    press("Expose");
    await sent("/mesh/services/expose", {
      name: "clock",
      port: 1123,
      protocol: "udp",
      target: { kind: "site", name: "clocks" },
      target_port: 123,
      tags: [],
      access: "all",
      nodes: [],
    });
  });

  it("gives more nodes a service without asking, and asks before it takes one away", async () => {
    const { request, sent } = show(
      {},
      { ...TARGETS, "/mesh/services/list": [exposed()], "/mesh/services/change": {} },
    );
    const settings = {
      name: "sync",
      target: { kind: "app", app: "tamanu", service: "web" },
      target_port: 80,
      tags: [],
      access: "nodes",
      compression: true,
    };
    await rowOf("sync");
    fireEvent.click(button("Edit sync"));
    fireEvent.click(dialog().getByRole("checkbox", { name: /Front desk phone/ }));
    press("Save");
    await sent("/mesh/services/change", { ...settings, nodes: ["facility", "backup", "phone"] });
    await closed();

    request.mockClear();
    fireEvent.click(button("Edit sync"));
    fireEvent.click(dialog().getByRole("checkbox", { name: /Facility C/ }));
    press("Save");
    expect(dialog().getByText("Take sync away from Facility C?")).toBeTruthy();
    expect(dialog().getByText("Open connections close at once.")).toBeTruthy();
    expect(request).not.toHaveBeenCalledWith("/mesh/services/change", expect.anything());
    press("Take away");
    await sent("/mesh/services/change", { ...settings, nodes: ["backup"] });
  });

  it("does not take a service away in write mode", async () => {
    show({}, { ...TARGETS, "/mesh/services/list": [exposed()] }, "write");
    await rowOf("sync");
    fireEvent.click(button("Edit sync"));
    const save = () => dialog().getByRole("button", { name: "Save" }) as HTMLButtonElement;
    expect(save().disabled).toBe(false);
    fireEvent.click(dialog().getByRole("checkbox", { name: /Facility C/ }));
    expect(save().disabled).toBe(true);
  });

  it("keeps a target that is missing and a node that is trusted no longer", async () => {
    const { sent } = show(
      {},
      {
        "/services/exported/list": [],
        "/services/site/list": [],
        "/mesh/services/list": [exposed({ nodes: [tablet], target_missing: true })],
        "/mesh/services/change": {},
      },
    );
    await rowOf("sync");
    fireEvent.click(button("Edit sync"));
    expect(
      (dialog().getByRole("checkbox", { name: /Ward tablet/ }) as HTMLInputElement).checked,
    ).toBe(true);
    type("Tags", "old");
    press("Save");
    await sent("/mesh/services/change", {
      name: "sync",
      target: { kind: "app", app: "tamanu", service: "web" },
      target_port: 80,
      tags: ["old"],
      access: "nodes",
      nodes: ["tablet"],
      compression: true,
    });
  });

  it("stops exposing a service once that is confirmed", async () => {
    const { confirms } = show(
      {},
      { "/mesh/services/list": [exposed()], "/mesh/services/unexpose": { closed: 2 } },
    );
    await rowOf("sync");
    await confirms(
      ["Stop exposing sync", /close at once/, "Stop exposing"],
      "/mesh/services/unexpose",
      { name: "sync" },
    );
  });
});

// spec: UI#mesh
describe("takenFrom", () => {
  const nodes = [facility, phone];
  const some = new Set(["facility"]);
  it.each([
    ["nodes", "all", some, null],
    ["nodes", "hosts", some, "Front desk phone"],
    ["nodes", "nodes", some, "Front desk phone"],
    ["nodes", "nodes", new Set(["facility", "phone", "backup"]), null],
    ["hosts", "all", some, null],
    ["hosts", "hosts", some, null],
    ["hosts", "nodes", some, "every server but those chosen"],
    ["all", "hosts", some, "phones and laptops"],
    ["all", "nodes", new Set<string>(), "every node"],
  ] as const)("from %s to %s", (before, after, chosen, lost) => {
    expect(takenFrom({ access: before, nodes: [...nodes] }, after, chosen)).toBe(lost);
  });
});
