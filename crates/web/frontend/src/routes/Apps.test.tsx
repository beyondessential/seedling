import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderWithSession } from "../test/harness";
import type { AppSummary } from "../lib/types";
import Apps from "./Apps";

const apps: AppSummary[] = [
  {
    name: "shop",
    status: "running",
    fault_count: 2,
    description: "An online shop",
  },
  { name: "blog", status: "degraded" },
];

describe("Apps", () => {
  // spec: UI#app-status
  it("shows an app's Canopy application types, coloured by status, each leading to its filtered detail", async () => {
    renderWithSession(<Apps />, {
      fixtures: {
        "/apps/list": [
          {
            name: "central",
            status: "running",
            canopy_applications: [
              { type: "tamanu", status: "running" },
              { type: "postgres", status: "degraded" },
            ],
          },
          { name: "plain", status: "running", canopy_applications: [] },
        ],
      },
    });
    const row = (await screen.findByText("central")).closest("tr")!;
    const types = within(row)
      .getAllByRole("link")
      .map((link) => [link.textContent, link.getAttribute("href")]);
    expect(types).toEqual([
      ["tamanu", "/apps/central?application=tamanu"],
      ["postgres", "/apps/central?application=postgres"],
    ]);
    const plain = screen.getByText("plain").closest("tr")!;
    expect(within(plain).queryAllByRole("link")).toHaveLength(0);
  });

  // spec: ACI#cancellation
  // An installing app often has no operation running, and a cancel then has
  // nothing to cancel.
  it("offers to cancel an operation only while one runs", async () => {
    renderWithSession(<Apps />, {
      fixtures: {
        "/apps/list": [
          { name: "shop", status: "operating" },
          { name: "blog", status: "installing" },
        ],
      },
      safetyMode: "dangerous",
    });
    expect(await screen.findByText("blog")).toBeTruthy();
    expect(screen.getAllByRole("button", { name: "Cancel operation" })).toHaveLength(1);
  });

  // spec: UI#operator-capabilities
  it("renders the empty state", async () => {
    renderWithSession(<Apps />, {
      fixtures: { "/apps/list": [] },
    });
    expect(await screen.findByText("No apps registered.")).toBeTruthy();
  });

  // spec: UI#operator-capabilities
  // spec: UI#app-status
  it("renders app rows with status chips and fault counts", async () => {
    renderWithSession(<Apps />, {
      fixtures: { "/apps/list": apps },
    });
    expect(await screen.findByText("shop")).toBeTruthy();
    expect(screen.getByText("blog")).toBeTruthy();
    expect(screen.getByText("An online shop")).toBeTruthy();
    expect(screen.getByText("running")).toBeTruthy();
    expect(screen.getByText("degraded")).toBeTruthy();
    expect(screen.getByText("2 faults")).toBeTruthy();
  });

  // spec: UI#app-status
  it("shows a fault count in the fault colour beside the status, and none at zero faults", async () => {
    renderWithSession(<Apps />, {
      fixtures: {
        "/apps/list": [
          { name: "shop", status: "running", fault_count: 2 },
          { name: "blog", status: "degraded", fault_count: 0 },
        ],
      },
    });
    const count = await screen.findByText("2 faults");
    expect(count.closest(".MuiChip-root")!.className).toContain("MuiChip-colorError");
    const cell = count.closest("td")!;
    expect(within(cell).getByText("running")).toBeTruthy();
    expect(screen.queryByText(/^0 fault/)).toBeNull();
    expect(within(screen.getByText("blog").closest("tr")!).queryByText(/fault/)).toBeNull();
  });

  // spec: UI#priority
  it("marks a raised or lowered priority beside the status by colour, and marks none at normal", async () => {
    renderWithSession(<Apps />, {
      fixtures: {
        "/apps/list": [
          { name: "shop", status: "running", priority: "high" },
          { name: "blog", status: "running", priority: "low" },
          { name: "wiki", status: "running", priority: "normal" },
        ],
      },
    });
    const high = await screen.findByText("high priority");
    const low = screen.getByText("low priority");
    expect(high.closest(".MuiChip-root")!.className).toContain("MuiChip-colorSuccess");
    expect(low.closest(".MuiChip-root")!.className).toContain("MuiChip-colorWarning");
    expect(within(high.closest("td")!).getByText("running")).toBeTruthy();
    expect(within(screen.getByText("wiki").closest("tr")!).queryByText(/priority/)).toBeNull();
  });

  it("shows an error alert when the app list query fails", async () => {
    renderWithSession(<Apps />, {
      fixtures: {
        "/apps/list": { ok: false, error: { code: "internal", message: "db exploded" } },
      },
    });
    expect(await screen.findByText(/db exploded/)).toBeTruthy();
  });

});
