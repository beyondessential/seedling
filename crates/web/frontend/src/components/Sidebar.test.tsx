import { fireEvent, screen, within } from "@testing-library/react";
import { useLocation } from "react-router-dom";
import { afterEach, describe, expect, it, vi } from "vitest";
import { renderWithSession, type RenderWithSessionOptions } from "../test/harness";
import { NAVIGATION } from "../lib/navigation";
import type {
  ConnectedClients,
  FaultRecord,
  HeldVolume,
  WebSession,
} from "../lib/types";
import { Sidebar } from "./Sidebar";

function webSession(id: string, safetyMode: WebSession["safety_mode"]): WebSession {
  return {
    id,
    connected_at: "2026-07-09T09:00:00Z",
    last_seen: "2026-07-09T10:00:00Z",
    actor_kind: "web",
    actor_id: id,
    actor_display: null,
    safety_mode: safetyMode,
  };
}

const faults: FaultRecord[] = [
  {
    id: "f-1",
    app: "shop",
    kind: "container_crashed",
    timestamp: "2026-07-09T10:00:00Z",
    description: "exited 137",
  },
  {
    id: "f-2",
    app: "blog",
    kind: "healthcheck_failed",
    timestamp: "2026-07-09T10:01:00Z",
    description: "unreachable",
  },
];

const heldVolume: HeldVolume = {
  id: "h-1",
  app: "shop",
  volume_name: "data",
  display_name: "shop/data",
  reason: "app-script update removed the volume",
  held_at: "2026-07-09T09:30:00Z",
};

// The harness sets webSessionId to "test-web-session"; sessions with that id
// belong to us and must not count towards peer elevation.
const clients: ConnectedClients = {
  web: [webSession("test-web-session", "read"), webSession("peer-1", "read")],
  shells: [
    {
      session_id: "sh-1",
      app: "shop",
      name: "db",
      opened_at: "2026-07-09T09:45:00Z",
    },
  ],
  forwards: [],
  actors: [],
};

const section = (name: string) =>
  screen.getByRole("button", { name: new RegExp(`^${name}`) });

function Here() {
  return <output>{useLocation().pathname}</output>;
}

/** Render the sidebar as on a screen too narrow for it beside a page. */
function renderNarrow(options: RenderWithSessionOptions = {}) {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: query.includes("max-width"),
    media: query,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  }));
  return renderWithSession(
    <>
      <Sidebar />
      <Here />
    </>,
    options,
  );
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("Sidebar", () => {
  it("shows the hostname and sets the tab title", async () => {
    renderWithSession(<Sidebar />, {
      fixtures: {
        "/server/status": { hostname: "sprout.example", version: "0.4.1" },
        "/connected-clients/list": clients,
      },
    });
    expect(await screen.findByText("sprout.example")).toBeTruthy();
    expect(document.title).toBe("sprout.example · Seedling");

  });

  // spec: UI#navigation
  it("leads to every page from its section", () => {
    renderWithSession(<Sidebar />, { route: "/about" });
    for (const { name, pages } of NAVIGATION) {
      if (section(name).getAttribute("aria-expanded") === "false") {
        fireEvent.click(section(name));
      }
      for (const page of pages) {
        const link = screen.getByRole("link", { name: page.name });
        expect(link.getAttribute("href")).toBe(page.path);
      }
    }
  });

  // spec: UI#navigation
  it("opens the section of the page the operator is on, and marks both", () => {
    renderWithSession(<Sidebar />, { route: "/infra/proxy/logs" });
    expect(section("System").getAttribute("aria-expanded")).toBe("true");
    expect(section("System").dataset.current).toBe("true");
    for (const other of ["Apps", "Logs", "Network", "Storage"]) {
      expect(section(other).getAttribute("aria-expanded")).toBe("false");
      expect(section(other).dataset.current).toBeUndefined();
    }
    const marked = screen
      .getAllByRole("link")
      .filter((l) => l.getAttribute("aria-current") === "page");
    expect(marked.map((l) => l.textContent)).toEqual(["Infrastructure"]);
  });

  // spec: UI#navigation
  it("lets the operator close the section they are in, and opens it on arriving again", () => {
    renderWithSession(<Sidebar />, { route: "/services" });
    fireEvent.click(section("Network"));
    expect(screen.queryByRole("link", { name: "Services" })).toBeNull();

    fireEvent.click(section("Storage"));
    fireEvent.click(screen.getByRole("link", { name: "Backups" }));
    expect(section("Network").getAttribute("aria-expanded")).toBe("false");

    fireEvent.click(section("Network"));
    fireEvent.click(screen.getByRole("link", { name: "Ingresses" }));
    expect(section("Network").getAttribute("aria-expanded")).toBe("true");
    expect(section("Storage").getAttribute("aria-expanded")).toBe("false");
  });

  it("shows no counts and a default title when everything is quiet", async () => {
    renderWithSession(<Sidebar />, {
      route: "/faults",
      fixtures: { "/server/status": { hostname: "", version: "0.4.1" } },
    });
    expect(await screen.findByText("Seedling")).toBeTruthy();
    expect(document.title).toBe("Seedling");
    expect(screen.queryByTitle(/fault/)).toBeNull();
  });

  // spec: UI#navigation
  it("shows a page's count beside it, and beside its section while that is closed", async () => {
    renderWithSession(<Sidebar />, {
      route: "/faults",
      fixtures: { "/faults/list": faults, "/volumes/held/list": [heldVolume] },
    });
    const count = await screen.findByTitle("2 active faults");
    expect(count.textContent).toBe("2");
    expect(count.closest("a")?.getAttribute("href")).toBe("/faults");
    fireEvent.click(section("Logs"));
    expect(screen.getByTitle("2 active faults").closest("button")).toBe(section("Logs"));

    const held = await screen.findByTitle("1 held volume pending review");
    expect(held.closest("button")).toBe(section("Storage"));
    fireEvent.click(section("Storage"));
    expect(
      screen.getByTitle("1 held volume pending review").closest("a")?.getAttribute("href"),
    ).toBe("/volumes");
  });

  // spec: UI#connected-clients
  it("counts only open web sessions in the sessions badge", async () => {
    renderWithSession(<Sidebar />, {
      fixtures: { "/connected-clients/list": clients },
    });
    // 2 web sessions; the open shell does not count.
    const link = await screen.findByRole("link", { name: "2 open web sessions" });
    expect(link.getAttribute("href")).toBe("/keys");
    expect(link.textContent).toBe("2");
  });

  // spec: UI#guarded-controls
  it("flags peer sessions in elevated modes but ignores our own session", async () => {
    const elevated: ConnectedClients = {
      ...clients,
      web: [
        webSession("test-web-session", "dangerous"),
        webSession("peer-1", "dangerous"),
        webSession("peer-2", "write"),
      ],
    };
    renderWithSession(<Sidebar />, {
      fixtures: { "/connected-clients/list": elevated },
    });
    const badge = await screen.findByText("3");
    fireEvent.mouseOver(badge.closest("a")!);
    const tooltip = await screen.findByRole("tooltip");
    expect(tooltip.textContent).toContain("3 open web sessions");
    expect(tooltip.textContent).toContain("1 in dangerous mode");
    expect(tooltip.textContent).toContain("1 in write mode");
  });

  // spec: UI#guarded-controls
  it("flags the safety mode control with the highest peer mode, whatever our own mode", async () => {
    const elevated: ConnectedClients = {
      ...clients,
      web: [
        webSession("test-web-session", "read"),
        webSession("peer-1", "write"),
        webSession("peer-2", "dangerous"),
      ],
    };
    renderWithSession(<Sidebar />, {
      fixtures: { "/connected-clients/list": elevated },
    });
    const flag = await screen.findByTestId("peer-mode-flag");
    expect(flag.getAttribute("data-peer-mode")).toBe("dangerous");
    expect(flag.className).toContain("MuiChip-colorError");
  });

  // spec: UI#guarded-controls
  it("flags a write-mode peer in the warning colour and flags nothing for read peers", async () => {
    const { unmount } = renderWithSession(<Sidebar />, {
      fixtures: {
        "/connected-clients/list": { ...clients, web: [webSession("peer-1", "write")] },
      },
    });
    const flag = await screen.findByTestId("peer-mode-flag");
    expect(flag.getAttribute("data-peer-mode")).toBe("write");
    expect(flag.className).toContain("MuiChip-colorWarning");
    unmount();
    renderWithSession(<Sidebar />, {
      fixtures: { "/connected-clients/list": clients },
    });
    await screen.findByText("2");
    expect(screen.queryByTestId("peer-mode-flag")).toBeNull();
  });

  // spec: UI#guarded-controls
  it("does not flag elevation when only our own session is elevated", async () => {
    const ownOnly: ConnectedClients = {
      web: [webSession("test-web-session", "dangerous")],
      shells: [],
      forwards: [],
      actors: [],
    };
    renderWithSession(<Sidebar />, {
      fixtures: { "/connected-clients/list": ownOnly },
    });
    const badge = await screen.findByText("1");
    fireEvent.mouseOver(badge.closest("a")!);
    const tooltip = await screen.findByRole("tooltip");
    expect(tooltip.textContent).toBe("1 open web session");
    expect(screen.queryByTestId("peer-mode-flag")).toBeNull();
  });

  // spec: UI#operator-capabilities
  it("says so when a count could not be read instead of showing none", async () => {
    renderWithSession(<Sidebar />, {
      fixtures: {
        "/faults/list": { ok: false, error: { code: "internal", message: "db gone" } },
      },
    });
    expect(await screen.findByText("counts unavailable")).toBeTruthy();
  });

  // spec: UI#navigation
  it("hides behind a menu button on a narrow screen until opened, and closes on a choice", async () => {
    renderNarrow({ fixtures: { "/faults/list": faults } });
    expect(screen.queryByRole("navigation")).toBeNull();
    const shown = await screen.findByTitle("2 active faults");
    expect(shown.closest("a")?.getAttribute("href")).toBe("/faults");
    expect(screen.getByTestId("safety-mode").textContent).toBe("Read-only");

    fireEvent.click(screen.getByRole("button", { name: "Open navigation" }));
    const nav = screen.getByRole("navigation", { name: "Main" });
    fireEvent.click(within(nav).getByRole("link", { name: "Images" }));
    expect(screen.getByRole("status", { hidden: true }).textContent).toBe("/images");
    await vi.waitFor(() => expect(screen.queryByRole("navigation")).toBeNull());
  });

  // spec: UI#navigation
  it("does not pass off unread faults as none on a narrow screen", async () => {
    renderNarrow({
      fixtures: {
        "/faults/list": { ok: false, error: { code: "internal", message: "db gone" } },
      },
    });
    expect((await screen.findByTitle("Fault count unavailable")).textContent).toBe("?");
  });
});
