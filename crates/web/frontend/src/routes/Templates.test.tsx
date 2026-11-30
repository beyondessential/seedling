import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { useLocation } from "react-router-dom";
import { describe, expect, it } from "vitest";
import { renderWithSession } from "../test/harness";
import type { TemplateSummary } from "../lib/types";

import Templates from "./Templates";

const templates: TemplateSummary[] = [
  {
    name: "postgres",
    description: "A PostgreSQL database",
    created_at: "2026-07-01T00:00:00Z",
  },
  { name: "redis-cache", description: null, created_at: "2026-07-02T00:00:00Z" },
];

describe("Templates", () => {
  it("renders the empty state", async () => {
    renderWithSession(<Templates />, { fixtures: { "/templates/list": [] } });
    expect(await screen.findByText("No templates uploaded.")).toBeTruthy();
  });

  it("renders template rows and the apps breadcrumb", async () => {
    renderWithSession(<Templates />, { fixtures: { "/templates/list": templates } });
    expect(await screen.findByText("postgres")).toBeTruthy();
    expect(screen.getByText("A PostgreSQL database")).toBeTruthy();
    expect(screen.getByText("redis-cache")).toBeTruthy();
    const crumb = screen.getByRole("link", { name: "Apps" });
    expect(crumb.getAttribute("href")).toBe("/");
  });

  it("shows an error alert when the query fails", async () => {
    renderWithSession(<Templates />, {
      fixtures: {
        "/templates/list": { ok: false, error: { code: "internal", message: "db exploded" } },
      },
    });
    expect(await screen.findByText(/db exploded/)).toBeTruthy();
  });

  it("opens the new template page in write mode", async () => {
    function LocationProbe() {
      return <span data-testid="pathname">{useLocation().pathname}</span>;
    }
    renderWithSession(
      <>
        <Templates />
        <LocationProbe />
      </>,
      { fixtures: { "/templates/list": templates }, safetyMode: "write" },
    );
    fireEvent.click(await screen.findByRole("button", { name: "New template" }));
    expect(screen.getByTestId("pathname").textContent).toBe("/templates/new");
  });

  it("removes a template via /templates/remove after confirmation", async () => {
    const { request } = renderWithSession(<Templates />, {
      fixtures: { "/templates/list": templates },
      safetyMode: "dangerous",
    });
    const row = (await screen.findByText("postgres")).closest("tr")!;
    fireEvent.click(within(row).getByRole("button"));
    fireEvent.click(await screen.findByRole("button", { name: "Remove" }));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/templates/remove",
        { name: "postgres" },
      ]),
    );
  });

  it("keeps the new and remove buttons disabled in read mode", async () => {
    renderWithSession(<Templates />, {
      fixtures: { "/templates/list": templates },
    });
    const row = (await screen.findByText("postgres")).closest("tr")!;
    expect(within(row).getByRole("button")).toHaveProperty("disabled", true);
    expect(screen.getByRole("button", { name: "New template" })).toHaveProperty(
      "disabled",
      true,
    );
  });
});
