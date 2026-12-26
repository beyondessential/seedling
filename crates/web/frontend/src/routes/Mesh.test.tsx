import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type {
  MeshNode,
  MeshNodeSummary,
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
  canopy_nodes: [],
  former_secrets: 0,
  secret_changed_at: ago(49),
};
const alone: RunningMesh = { ...status, alone: true };
const facility = node("facility", { description: "Facility C" });
const backup = node("backup", { description: "Backup central" });
const phone = node("phone", {
  description: "Front desk phone",
  node_type: "device_signer",
  route: "idle",
});
const tablet = summary("tablet", { description: "Ward tablet", node_type: "device_member" });

function show(
  of: (Partial<RunningMesh> | StoppedMesh) & { nodes?: MeshNode[]; removals?: MeshRemoval[] } = {},
  options: RenderWithSessionOptions = {},
) {
  const { nodes = [backup, facility, phone], removals = [], ...changes } = of;
  return renderWithSession(<Mesh />, {
    safetyMode: "dangerous",
    ...options,
    fixtures: {
      "/mesh/status": { ...status, ...changes },
      "/mesh/nodes/list": nodes,
      "/mesh/invites/list": [],
      "/mesh/removals/list": removals,
      ...options.fixtures,
    },
  });
}

const button = (name: string | RegExp) => screen.getByRole("button", { name }) as HTMLButtonElement;
const rowOf = async (name: string) =>
  (await screen.findByText(name)).closest("tr") as HTMLElement;
const dialog = () => within(screen.getByRole("dialog"));

// spec: UI#mesh
describe("Mesh", () => {
  it("shows the host's own node", async () => {
    show({ secret_behind: [facility], former_secrets: 1 });
    expect(await screen.findByText("own.mesh.internal")).toBeTruthy();
    expect(screen.getByText("Host signer")).toBeTruthy();
    expect(screen.getByText("Changed 2d ago, Facility C still has the old one")).toBeTruthy();
    expect(button("Drop old secret")).toBeTruthy();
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
    expect(within(hosts).queryByText("Front desk phone")).toBeNull();
    const gone = await rowOf("Facility C");
    expect(gone.textContent).toContain("unreachable3d ago");
    const devices = screen.getByRole("table", { name: "Device nodes" });
    expect(devices.textContent).toContain("idle1h ago");
    expect(devices.textContent).not.toContain("unreachable");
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

  it("offers a host in a mesh of one an invite and a ticket in place of the lists", async () => {
    show({ ...alone, nodes: [] });
    expect(await screen.findByText("Invite another node")).toBeTruthy();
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
    show({}, { safetyMode: "read" });
    await rowOf("Backup central");
    for (const name of ["New invite", "Rotate", "Leave", "Remove Backup central…"]) {
      expect(button(name).disabled).toBe(true);
    }
  });

  it("says why nothing can be shown, and discards what cannot be read once confirmed", async () => {
    const unreadable = { ...alone, state: "unreadable" as const, problem: "a.key: it is damaged" };
    const { request } = show(unreadable, { fixtures: { "/mesh/discard": {} } });
    expect(await screen.findByText("a.key: it is damaged")).toBeTruthy();
    expect(screen.queryByText("This host")).toBeNull();
    expect(request).not.toHaveBeenCalledWith("/mesh/nodes/list", expect.anything());
    fireEvent.click(button("Discard"));
    expect(request).not.toHaveBeenCalledWith("/mesh/discard", expect.anything());
    expect(dialog().getByText(/as a new node/)).toBeTruthy();
    fireEvent.click(dialog().getByRole("button", { name: "Discard" }));
    await waitFor(() => expect(request).toHaveBeenCalledWith("/mesh/discard", {}));
  });

  it("offers no discarding while the mesh process is only out of reach", async () => {
    show({ state: "unavailable", problem: "it does not answer" });
    expect(await screen.findByText("The mesh process cannot be reached")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Discard" })).toBeNull();
  });
});

// spec: UI#mesh
describe("Mesh invites", () => {
  it("creates a ticket and shows it only until it is closed", async () => {
    const { request } = show(
      {},
      {
        fixtures: {
          "/mesh/invites/issue": {
            invite_id: "i",
            node_type: "host_member",
            issued_at: ago(0),
            expires_at: ago(-24 * 7),
            held_for: null,
            ticket: "seedling-ticket-1.abc",
          },
        },
      },
    );
    await rowOf("Backup central");
    fireEvent.click(button("New invite"));
    expect(dialog().getByText("203.0.113.40:6374")).toBeTruthy();
    expect(dialog().getByText("seen by other nodes")).toBeTruthy();
    expect(dialog().queryByText(/device/i)).toBeNull();
    fireEvent.click(dialog().getByRole("radio", { name: "Host member" }));
    fireEvent.change(dialog().getByLabelText("Add an address or name"), {
      target: { value: "central.example.org" },
    });
    fireEvent.click(dialog().getByLabelText("in 7 days"));
    fireEvent.click(dialog().getByRole("button", { name: "Create ticket" }));
    expect(await screen.findByDisplayValue("seedling-ticket-1.abc")).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/mesh/invites/issue", {
      node_type: "host_member",
      addresses: ["central.example.org"],
      days: 7,
    });
    expect(dialog().getByText(/Mesh page within 7 days/)).toBeTruthy();
    fireEvent.click(dialog().getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByDisplayValue("seedling-ticket-1.abc")).toBeNull());
  });

  it("cancels an invite once that is confirmed", async () => {
    const { request } = show(
      {},
      {
        fixtures: {
          "/mesh/invites/list": [
            {
              invite_id: "i",
              node_type: "host_signer",
              issued_at: ago(0),
              expires_at: ago(-21.5),
              held_for: null,
            },
          ],
          "/mesh/invites/cancel": {},
        },
      },
    );
    expect(await screen.findByText("in 21h")).toBeTruthy();
    fireEvent.click(button("Cancel invite"));
    expect(request).not.toHaveBeenCalledWith("/mesh/invites/cancel", expect.anything());
    fireEvent.click(dialog().getByRole("button", { name: "Cancel invite" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/mesh/invites/cancel", { invite_id: "i" }),
    );
  });
});

// spec: UI#mesh
// spec: MSHM#joining
describe("Joining", () => {
  it("asks about the servers that come with the other one before it joins them", async () => {
    const { request } = show(
      {},
      {
        fixtures: {
          "/mesh/join": (params: unknown) => {
            const { confirmed } = params as { confirmed: string[] };
            const outcome = confirmed.length > 0 ? "joined" : "unconfirmed";
            return { outcome, node: backup, hosts: [facility], devices: 2, removed: [] };
          },
        },
      },
    );
    await rowOf("Backup central");
    fireEvent.click(button("Join with a ticket"));
    fireEvent.change(dialog().getByLabelText("Ticket"), { target: { value: " ticket\n" } });
    fireEvent.click(dialog().getByRole("button", { name: "Join" }));
    expect(await screen.findByText("Join Backup central?")).toBeTruthy();
    expect(dialog().getByText("Facility C")).toBeTruthy();
    expect(dialog().getByText("2 devices come with them.")).toBeTruthy();
    fireEvent.click(dialog().getByRole("button", { name: "Join" }));
    expect(await screen.findByText("Joined")).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/mesh/join", {
      ticket: "ticket",
      confirmed: ["facility"],
    });
  });

  it("goes on showing what was removed once the page has changed", async () => {
    let joined = false;
    show(
      {},
      {
        fixtures: {
          "/mesh/status": () => (joined ? status : alone),
          "/mesh/nodes/list": () => (joined ? [backup] : []),
          "/mesh/join": () => {
            joined = true;
            return { outcome: "joined", node: backup, hosts: [], devices: 0, removed: [facility] };
          },
        },
      },
    );
    fireEvent.change(await screen.findByLabelText("Ticket"), { target: { value: "ticket" } });
    fireEvent.click(button("Join"));
    expect(await screen.findByText(/had removed these/)).toBeTruthy();
    expect(await screen.findByRole("table", { name: "Host nodes", hidden: true })).toBeTruthy();
    expect(dialog().getByText("Facility C")).toBeTruthy();
    fireEvent.click(dialog().getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});

const pending: MeshRemoval = {
  node: facility,
  state: "pending",
  signers: [backup],
  reason: "revoked",
  keep: ["tablet"],
  undo: [],
};

/** Reviews as a host does: a node is kept, or a removal undone, where asked. */
function reviewed(params: unknown): MeshReview {
  const { reason, keep, undo } = params as { reason?: string; keep: string[]; undo: string[] };
  const revoked = reason === "revoked";
  const lost = summary("lost", { description: "Pharmacy tablet", node_type: "device_member" });
  return {
    review: JSON.stringify(params),
    node: phone,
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
    const { request } = show(
      {},
      { fixtures: { "/mesh/removals/review": reviewed, "/mesh/removals/add": {} } },
    );
    await rowOf("Front desk phone");
    fireEvent.click(button("Remove Front desk phone…"));
    expect(dialog().getByText(/cut off from the whole mesh/)).toBeTruthy();
    for (const radio of dialog().getAllByRole("radio")) {
      expect((radio as HTMLInputElement).checked).toBe(false);
    }
    const remove = dialog().getByRole("button", { name: "Remove" }) as HTMLButtonElement;
    expect(remove.disabled).toBe(true);

    fireEvent.click(dialog().getByRole("radio", { name: "Lost or stolen" }));
    const letIn = await screen.findByRole("table", { name: "Nodes it let in" });
    expect(within(letIn).getByText("removed")).toBeTruthy();
    fireEvent.click(dialog().getByRole("button", { name: "Keep all" }));
    expect(await within(letIn).findByText("stays")).toBeTruthy();
    fireEvent.click(dialog().getByRole("button", { name: "Undo the removal of Pharmacy tablet" }));
    expect(await dialog().findByText("comes back")).toBeTruthy();

    expect(request).not.toHaveBeenCalledWith("/mesh/removals/add", expect.anything());
    fireEvent.click(remove);
    const choices = { node: "phone", reason: "revoked", keep: ["tablet"], undo: ["lost"] };
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/mesh/removals/add", {
        ...choices,
        review: JSON.stringify(choices),
      }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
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
        fixtures: {
          "/mesh/removals/review": () => ({
            ...reviewed({ keep: [], undo: [] }),
            review: `${version}`,
          }),
          "/mesh/removals/add": () => {
            version = 1;
            return { ok: false, error: { code: "requirements_invalid", message: "stale" } };
          },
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
    const { request } = show(
      { removals: [pending] },
      { fixtures: { "/mesh/removals/review": reviewed, "/mesh/removals/dismiss": {} } },
    );
    expect(await screen.findByText("Backup central has removed Facility C.")).toBeTruthy();
    fireEvent.click(button("Remove…"));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/mesh/removals/review", {
        node: "facility",
        reason: "revoked",
        keep: ["tablet"],
        undo: [],
      }),
    );
    fireEvent.click(dialog().getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    fireEvent.click(button("Keep it"));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/mesh/removals/dismiss", { node: "facility" }),
    );
  });
});

// spec: MSHM#leaving
describe("Leaving", () => {
  it.each([
    [[backup], /Backup central knows that this server has left/],
    [[], /none could be reached/],
    [null, /another machine uses the same identity/],
  ])("says who heard: %#", async (told, said) => {
    const { request } = show({}, { fixtures: { "/mesh/leave": { told } } });
    await rowOf("Backup central");
    fireEvent.click(button("Leave"));
    expect(request).not.toHaveBeenCalledWith("/mesh/leave", expect.anything());
    fireEvent.click(dialog().getByRole("button", { name: "Leave" }));
    expect(await screen.findByText(said)).toBeTruthy();
    expect(screen.queryByText(/remove it/i)).toBeNull();
  });
});

// spec: UI#mesh
describe("The host's own settings", () => {
  it("sets the description and the DNS names", async () => {
    const { request } = show({}, { fixtures: { "/mesh/describe": {}, "/mesh/names": {} } });
    await rowOf("Backup central");
    fireEvent.click(button("Edit description"));
    fireEvent.change(dialog().getByLabelText("Description"), { target: { value: " " } });
    fireEvent.click(dialog().getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/mesh/describe", { description: null }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    fireEvent.click(button("Edit DNS names"));
    fireEvent.change(dialog().getByLabelText("DNS names"), {
      target: { value: "a.example\nb.example" },
    });
    fireEvent.click(dialog().getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/mesh/names", { names: ["a.example", "b.example"] }),
    );
  });

  it("shows which nodes may lack the current secret before it drops the old one", async () => {
    const { request } = show(
      { secret_behind: [facility, backup], former_secrets: 1 },
      { fixtures: { "/mesh/secret/end-former": { ended: 1 } } },
    );
    await rowOf("Backup central");
    fireEvent.click(button("Drop old secret"));
    expect(
      dialog().getByText(/Facility C and Backup central may not have the current one/),
    ).toBeTruthy();
    fireEvent.click(dialog().getByRole("button", { name: "Drop" }));
    await waitFor(() => expect(request).toHaveBeenCalledWith("/mesh/secret/end-former", {}));
  });

  // spec: MSHM#identities
  it("shows each other identity, and gives one up once confirmed", async () => {
    const other = { ...status.identities[0], node_id: "o", mesh_name: "o.mesh.internal", primary: false };
    const { request } = show(
      { identities: [status.identities[0], other] },
      { fixtures: { "/mesh/identities/give-up": { told: [backup] }, "/mesh/identities/add": { node_id: "n" } } },
    );
    expect(await screen.findByText("o.mesh.internal")).toBeTruthy();
    fireEvent.click(button("Give up"));
    fireEvent.click(dialog().getByRole("button", { name: "Give up" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/mesh/identities/give-up", { node_id: "o" }),
    );
    expect(await screen.findByText(/knows that this server gave an identity up/)).toBeTruthy();
    fireEvent.click(button("Add"));
    await waitFor(() => expect(request).toHaveBeenCalledWith("/mesh/identities/add", {}));
  });

  // spec: MSHM#identities
  it("has a member add an identity with a ticket", async () => {
    const { request } = show(
      { node_type: "host_member" },
      { fixtures: { "/mesh/identities/add": { node_id: "n" } } },
    );
    await rowOf("Backup central");
    fireEvent.click(button("Add"));
    const add = dialog().getByRole("button", { name: "Add" }) as HTMLButtonElement;
    fireEvent.change(dialog().getByLabelText("Ticket"), { target: { value: " \n" } });
    expect(add.disabled).toBe(true);
    fireEvent.change(dialog().getByLabelText("Ticket"), { target: { value: " ticket\n" } });
    fireEvent.click(add);
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/mesh/identities/add", { ticket: "ticket" }),
    );
  });
});
