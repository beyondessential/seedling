import { fireEvent, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { renderWithSession } from "../test/harness";
import type { DefinitionProvenance, Template, TemplatePreview } from "../lib/types";
import EditTemplate from "./EditTemplate";

vi.mock("@uiw/react-codemirror", () => ({
  default: ({
    value,
    onChange,
  }: {
    value: string;
    onChange?: (v: string) => void;
  }) => (
    <textarea
      aria-label="script-editor"
      value={value}
      onChange={(e) => onChange?.(e.target.value)}
    />
  ),
}));

const template: Template = {
  name: "blog",
  body: 'app.deployment("web");',
  description: "A blog",
  created_at: "2026-07-01T00:00:00Z",
};

const pushed: DefinitionProvenance = {
  kind: "pushed",
  pushed_by: null,
  reported_origin: null,
  content_hash: "sha256:a",
  seedling_versions: null,
  metadata: {},
};

const fetched: DefinitionProvenance = {
  ...pushed,
  kind: "fetched",
  reference: "ghcr.io/org/blog-def:1.0",
  digest: "sha256:b",
} as DefinitionProvenance;

const preview: TemplatePreview = { resources: [], params: [], actions: [], script_error: null };

function renderEdit(fixtures = {}, provenance = pushed) {
  return renderWithSession(<EditTemplate />, {
    route: "/templates/blog/edit",
    path: "/templates/:name/edit",
    safetyMode: "write",
    fixtures: {
      "/templates/show": template,
      "/templates/bundle": { provenance, bundle: { "app.seed.rhai": btoa(template.body) } },
      "/templates/preview": preview,
      "/templates/update": { name: "blog" },
      "/registries/tags": { tags: ["1.0", "1.1"] },
      ...fixtures,
    },
  });
}

describe("EditTemplate", () => {
  it("loads the template and disables save while unchanged", async () => {
    renderEdit();
    const editor = (await screen.findByLabelText("script-editor")) as HTMLTextAreaElement;
    await waitFor(() => expect(editor.value).toBe(template.body));
    expect((screen.getByLabelText(/Description/) as HTMLInputElement).value).toBe("A blog");
    const button = screen.getByRole("button", { name: "No changes" });
    expect(button.hasAttribute("disabled")).toBe(true);
  });

  // spec: UI#bundle-editor
  it("reviews and saves edited files, then navigates back to the template", async () => {
    const { request } = renderEdit();
    const editor = (await screen.findByLabelText("script-editor")) as HTMLTextAreaElement;
    await waitFor(() => expect(editor.value).toBe(template.body));
    fireEvent.change(editor, { target: { value: "// new body" } });
    fireEvent.click(screen.getByRole("button", { name: "Review & save" }));
    const bundle = { "app.seed.rhai": btoa("// new body") };
    await waitFor(() => expect(request).toHaveBeenCalledWith("/templates/preview", { bundle }));
    fireEvent.click(await screen.findByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/templates/update", { name: "blog", bundle }),
    );
    // Navigating to /templates/blog unmounts the edit route.
    await waitFor(() =>
      expect(screen.queryByLabelText("script-editor")).toBeNull(),
    );
  });

  it("sends only the description when the body is untouched", async () => {
    const { request } = renderEdit();
    const editor = (await screen.findByLabelText("script-editor")) as HTMLTextAreaElement;
    await waitFor(() => expect(editor.value).toBe(template.body));
    fireEvent.change(screen.getByLabelText(/Description/), {
      target: { value: "A better blog" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/templates/update", {
        name: "blog",
        description: "A better blog",
      }),
    );
  });

  it("trims the description, and does not count surrounding whitespace as a change", async () => {
    const { request } = renderEdit();
    await screen.findByLabelText("script-editor");
    const field = screen.getByLabelText(/Description/);
    fireEvent.change(field, { target: { value: "A blog  " } });
    expect(screen.getByRole("button", { name: "No changes" }).hasAttribute("disabled")).toBe(true);
    fireEvent.change(field, { target: { value: " A better blog " } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/templates/update", {
        name: "blog",
        description: "A better blog",
      }),
    );
  });

  // spec: UI#definition-forms
  it("opens a fetched template on its reference and sends it only once changed", async () => {
    const { request } = renderEdit({}, fetched);
    const input = (await screen.findByLabelText("Tag or reference")) as HTMLInputElement;
    expect(input.value).toBe("1.0");
    fireEvent.change(screen.getByLabelText(/Description/), { target: { value: "Blog" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/templates/update", { name: "blog", description: "Blog" }),
    );
  });

  // spec: UI#definition-forms
  it("shows the reference before saving a definition fetched from it", async () => {
    const { request } = renderEdit({}, fetched);
    fireEvent.change(await screen.findByLabelText("Tag or reference"), {
      target: { value: "1.1" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Review & save" }));
    expect(await screen.findByText("ghcr.io/org/blog-def:1.1")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/templates/update", {
        name: "blog",
        reference: "ghcr.io/org/blog-def:1.1",
      }),
    );
  });

  // spec: UI#bundle-editor
  it("offers nothing to save when the template's files cannot be read", async () => {
    renderEdit({
      "/templates/bundle": { ok: false, error: { code: "internal", message: "db error" } },
    });
    expect(await screen.findByText(/db error/)).toBeTruthy();
    expect(screen.queryByLabelText("script-editor")).toBeNull();
    expect(screen.getByRole("button", { name: "No changes" }).hasAttribute("disabled")).toBe(true);
  });

  it("shows an error when the template fails to load", async () => {
    renderWithSession(<EditTemplate />, {
      route: "/templates/blog/edit",
      path: "/templates/:name/edit",
      fixtures: {
        "/templates/show": {
          ok: false,
          error: { code: "not_found", message: "no such template" },
        },
      },
    });
    expect(await screen.findByText(/no such template/)).toBeTruthy();
  });
});
