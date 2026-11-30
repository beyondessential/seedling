import { fireEvent, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DefinitionProvenance, PlanResponse } from "../lib/types";
import { renderWithSession } from "../test/harness";
import UpdateDefinition from "./UpdateDefinition";

vi.mock("@uiw/react-codemirror", () => ({
  default: ({ value, onChange }: { value: string; onChange?: (v: string) => void }) => (
    <textarea
      aria-label="script-editor"
      value={value}
      onChange={(e) => onChange?.(e.target.value)}
    />
  ),
}));

const fetched: DefinitionProvenance = {
  kind: "fetched",
  reference: "ghcr.io/org/central-def:v2.11.3",
  digest: "sha256:4f1c9a02",
  content_hash: "sha256:aaaa",
  seedling_versions: null,
  metadata: {},
};

const fromGithub: DefinitionProvenance = {
  kind: "pushed",
  pushed_by: null,
  reported_origin: { url: "https://github.com/org/repo/tree/main/deploy", revision: "3e1f2a9" },
  content_hash: "sha256:0d9e",
  seedling_versions: null,
  metadata: {},
};

const pushed: DefinitionProvenance = { ...fromGithub, reported_origin: null };

const plan: PlanResponse = {
  diff: [{ resource_type: "deployment", resource_name: "api", change: "modified", fields: ["image"] }],
  gates_would_run: [],
  errors: [],
  rejections: [],
};

const bundle = { "app.seed.rhai": btoa("// v1") };

function mount(
  provenance: DefinitionProvenance,
  fixtures: Record<string, unknown> = {},
  route = "/apps/central/definition",
) {
  return renderWithSession(<UpdateDefinition />, {
    route,
    path: "/apps/:name/definition",
    safetyMode: "write",
    fixtures: {
      "/apps/bundle": { generation: 3, provenance, bundle },
      "/registries/tags": { tags: ["v2.11.3", "v2.12.0"] },
      "/apps/plan": plan,
      "/apps/update": { generation: 4 },
      "/images/list": { images: [] },
      "/images/pins/list": { pins: [] },
      ...fixtures,
    },
  });
}

const review = () => screen.getByRole("button", { name: /Review & apply|No changes/ });

describe("UpdateDefinition", () => {
  // spec: UI#definition-forms
  it("opens a fetched definition on its reference, then applies it and params in one update", async () => {
    const { request } = mount(fetched);
    const input = (await screen.findByLabelText("Tag or reference")) as HTMLInputElement;
    expect(input.value).toBe("v2.11.3");
    fireEvent.change(input, { target: { value: "v2.12.0" } });
    fireEvent.click(screen.getByRole("button", { name: "Change a param" }));
    fireEvent.change(screen.getByLabelText("Param"), { target: { value: "version" } });
    fireEvent.change(screen.getByLabelText("Value"), { target: { value: "2.12.0" } });
    fireEvent.click(screen.getByRole("button", { name: "Change a param" }));
    fireEvent.change(screen.getAllByLabelText("Param")[1], { target: { value: "legacy" } });
    fireEvent.click(screen.getAllByLabelText("Unset")[1]);
    fireEvent.click(review());
    expect(await screen.findByText(/Fetched from/)).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/apps/plan", {
      app: "central",
      proposed_reference: "ghcr.io/org/central-def:v2.12.0",
      discover_images: true,
      proposed_params: { version: "2.12.0", legacy: null },
    });
    fireEvent.click(screen.getByRole("button", { name: "Apply" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/update", {
        app: "central",
        reference: "ghcr.io/org/central-def:v2.12.0",
        params: { version: "2.12.0", legacy: null },
      }),
    );
    expect(request.mock.calls.filter((c) => c[0] === "/apps/update")).toHaveLength(1);
  });

  // spec: UI#app-definitions
  it("applies the parameter changes the plan was made with", async () => {
    let releasePlan: (v: unknown) => void = () => {};
    const planned = new Promise((resolve) => {
      releasePlan = resolve;
    });
    const { request } = mount(fetched, { "/apps/plan": () => planned.then(() => plan) });
    fireEvent.change(await screen.findByLabelText("Tag or reference"), {
      target: { value: "v2.12.0" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Change a param" }));
    fireEvent.change(screen.getByLabelText("Param"), { target: { value: "version" } });
    fireEvent.change(screen.getByLabelText("Value"), { target: { value: "2.12.0" } });
    fireEvent.click(review());
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/plan", {
        app: "central",
        proposed_reference: "ghcr.io/org/central-def:v2.12.0",
        discover_images: true,
        proposed_params: { version: "2.12.0" },
      }),
    );
    // Edited while the plan is still being made.
    fireEvent.change(screen.getByLabelText("Value"), { target: { value: "9.9.9" } });
    releasePlan(undefined);
    fireEvent.click(await screen.findByRole("button", { name: "Apply" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/update", {
        app: "central",
        reference: "ghcr.io/org/central-def:v2.12.0",
        params: { version: "2.12.0" },
      }),
    );
  });

  // spec: UI#images
  it("warns of the plan's images that are neither present nor pinned, from the plan alone", async () => {
    const { request } = mount(fetched, {
      "/apps/plan": {
        ...plan,
        images: {
          per_handler: [],
          all_images: ["ghcr.io/x/present:1", "ghcr.io/x/pinned:1", "ghcr.io/x/missing:1"],
        },
      },
      "/images/list": { images: [{ tags: ["ghcr.io/x/present:1"], digests: [] }] },
      "/images/pins/list": { pins: [{ reference: "ghcr.io/x/pinned:1" }] },
    });
    fireEvent.change(await screen.findByLabelText("Tag or reference"), {
      target: { value: "v2.12.0" },
    });
    fireEvent.click(review());
    expect(await screen.findByText(/ghcr.io\/x\/missing:1/)).toBeTruthy();
    expect(screen.queryByText(/ghcr.io\/x\/present:1/)).toBeNull();
    expect(screen.queryByText(/ghcr.io\/x\/pinned:1/)).toBeNull();
    expect(request.mock.calls.some((c) => c[0] === "/apps/images/discover")).toBe(false);
  });

  // spec: UI#app-definitions
  it("starts from a moved tag passed to it", async () => {
    mount(fetched, {}, `/apps/central/definition?reference=${encodeURIComponent("ghcr.io/org/central-def:v2.11.3")}`);
    const input = (await screen.findByLabelText("Tag or reference")) as HTMLInputElement;
    expect(input.value).toBe("v2.11.3");
    expect(review().hasAttribute("disabled")).toBe(false);
  });

  // spec: UI#app-definitions
  it("will not review a parameter named twice", async () => {
    const { request } = mount(fetched);
    await screen.findByLabelText("Tag or reference");
    fireEvent.click(screen.getByRole("button", { name: "Change a param" }));
    fireEvent.click(screen.getByRole("button", { name: "Change a param" }));
    for (const field of screen.getAllByLabelText("Param")) {
      fireEvent.change(field, { target: { value: "version" } });
    }
    expect(screen.getAllByText("Named more than once")).toHaveLength(2);
    expect(review().hasAttribute("disabled")).toBe(true);
    expect(request.mock.calls.filter((c) => c[0] === "/apps/plan")).toHaveLength(0);
  });

  // spec: UI#app-definitions
  it("shows a validator rejection and keeps Apply disabled", async () => {
    mount(fetched, {
      "/apps/plan": { ...plan, rejections: [{ name: "hostname", reason: "needs a fully qualified name" }] },
    });
    fireEvent.change(await screen.findByLabelText("Tag or reference"), {
      target: { value: "v2.12.0" },
    });
    fireEvent.click(review());
    expect(await screen.findByText(/needs a fully qualified name/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Apply" }).hasAttribute("disabled")).toBe(true);
  });

  // spec: UI#definition-forms
  it("opens a definition pushed from GitHub on its folder, and applies the files it previewed", async () => {
    const files = { "app.seed.rhai": btoa("// from github") };
    const origin = { url: "https://github.com/org/repo/tree/release/deploy", revision: "9b8c7d6" };
    const { request } = mount(fromGithub, {
      "/github/folder": { bundle: files, origin },
    });
    const url = (await screen.findByLabelText("GitHub folder URL")) as HTMLInputElement;
    expect(url.value).toBe("https://github.com/org/repo/tree/main/deploy");
    expect(review().hasAttribute("disabled")).toBe(true);
    fireEvent.change(url, { target: { value: origin.url } });
    fireEvent.click(review());
    expect(await screen.findByText("9b8c7d6")).toBeTruthy();
    expect(screen.getByText(origin.url)).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/apps/plan", {
      app: "central",
      proposed_bundle: files,
      discover_images: true,
    });
    fireEvent.click(screen.getByRole("button", { name: "Apply" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/update", { app: "central", bundle: files, origin }),
    );
    expect(request.mock.calls.filter((c) => c[0] === "/github/folder")).toHaveLength(1);
  });

  // spec: UI#bundle-editor
  it("opens any other pushed definition in the editor, and sends its files without an origin", async () => {
    const { request } = mount(pushed);
    const editor = (await screen.findByLabelText("script-editor")) as HTMLTextAreaElement;
    await waitFor(() => expect(editor.value).toBe("// v1"));
    expect(screen.getByRole("button", { name: "No changes" }).hasAttribute("disabled")).toBe(true);
    fireEvent.change(editor, { target: { value: "// v2" } });
    fireEvent.click(review());
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/plan", {
        app: "central",
        proposed_bundle: { "app.seed.rhai": btoa("// v2") },
        discover_images: true,
      }),
    );
    fireEvent.click(await screen.findByRole("button", { name: "Apply" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/update", {
        app: "central",
        bundle: { "app.seed.rhai": btoa("// v2") },
      }),
    );
  });

  // spec: UI#bundle-editor
  it("offers nothing to apply when the definition's files cannot be read", async () => {
    mount(pushed, {
      "/apps/bundle": { ok: false, error: { code: "internal", message: "db error" } },
    });
    expect(await screen.findByText(/db error/)).toBeTruthy();
    expect(screen.queryByLabelText("script-editor")).toBeNull();
    expect(screen.getByRole("button", { name: "Unavailable" }).hasAttribute("disabled")).toBe(
      true,
    );
  });
});
