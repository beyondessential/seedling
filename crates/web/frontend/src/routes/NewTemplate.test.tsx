import { fireEvent, screen, waitFor } from "@testing-library/react";
import { useLocation } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import type { TemplatePreview } from "../lib/types";
import { renderWithSession } from "../test/harness";
import NewTemplate from "./NewTemplate";

vi.mock("@uiw/react-codemirror", () => ({
  default: ({ value, onChange }: { value: string; onChange?: (v: string) => void }) => (
    <textarea
      aria-label="script-editor"
      value={value}
      onChange={(e) => onChange?.(e.target.value)}
    />
  ),
}));

function LocationProbe() {
  return <span data-testid="pathname">{useLocation().pathname}</span>;
}

const preview: TemplatePreview = {
  resources: [{ name: "db", type: "container" }],
  params: [],
  actions: [],
  script_error: null,
};

describe("NewTemplate", () => {
  // spec: UI#definition-forms
  it("previews the editor's bundle, then creates the template and opens it", async () => {
    const { request } = renderWithSession(
      <>
        <NewTemplate />
        <LocationProbe />
      </>,
      {
        safetyMode: "write",
        fixtures: { "/templates/preview": preview, "/templates/create": { name: "mysql" } },
      },
    );
    fireEvent.change(screen.getByLabelText("Template name"), { target: { value: "mysql" } });
    fireEvent.change(screen.getByLabelText("script-editor"), {
      target: { value: 'app.container("db");' },
    });
    fireEvent.click(screen.getByRole("button", { name: "Review & create" }));
    expect(await screen.findByText("Review new template")).toBeTruthy();
    const bundle = { "app.seed.rhai": btoa('app.container("db");') };
    expect(request).toHaveBeenCalledWith("/templates/preview", { bundle });
    fireEvent.click(screen.getByRole("button", { name: "Create template" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/templates/create", {
        name: "mysql",
        description: null,
        bundle,
      }),
    );
    await waitFor(() => expect(screen.getByTestId("pathname").textContent).toBe("/templates/mysql"));
  });

  // spec: UI#definition-forms
  it("creates a template from a reference, showing it before applying", async () => {
    const { request } = renderWithSession(<NewTemplate />, {
      safetyMode: "write",
      fixtures: { "/templates/preview": preview },
    });
    fireEvent.change(screen.getByLabelText("Template name"), { target: { value: "mysql" } });
    fireEvent.click(screen.getByRole("button", { name: "Reference" }));
    fireEvent.change(screen.getByLabelText("Reference"), {
      target: { value: "ghcr.io/org/mysql-def:8" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Review & create" }));
    expect(await screen.findByText("ghcr.io/org/mysql-def:8")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Create template" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/templates/create", {
        name: "mysql",
        description: null,
        reference: "ghcr.io/org/mysql-def:8",
      }),
    );
  });
});
