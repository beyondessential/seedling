import { fireEvent, screen, waitFor } from "@testing-library/react";
import { useLocation } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import { renderWithSession } from "../test/harness";
import type { TemplatePreview } from "../lib/types";
import CreateApp from "./CreateApp";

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

function LocationProbe() {
  const location = useLocation();
  return <span data-testid="pathname">{location.pathname}</span>;
}

const preview: TemplatePreview = {
  resources: [{ name: "web", type: "deployment" }],
  params: [],
  actions: [],
  script_error: null,
};

const script = 'app.deployment("web");';

function fillForm(appName = "shop") {
  fireEvent.change(screen.getByLabelText(/App name/), {
    target: { value: appName },
  });
  fireEvent.change(screen.getByLabelText("script-editor"), {
    target: { value: script },
  });
}

describe("CreateApp", () => {
  it("keeps the review button disabled in read mode", () => {
    renderWithSession(<CreateApp />);
    fillForm();
    const button = screen.getByRole("button", { name: "Review & create" });
    expect(button.hasAttribute("disabled")).toBe(true);
  });

  it("validates the app name on blur", () => {
    renderWithSession(<CreateApp />, { safetyMode: "write" });
    const nameField = screen.getByLabelText(/App name/);
    fireEvent.change(nameField, { target: { value: "x" } });
    fireEvent.blur(nameField);
    expect(
      screen.getByText("Name must be at least 3 characters."),
    ).toBeTruthy();
    expect(
      screen
        .getByRole("button", { name: "Review & create" })
        .hasAttribute("disabled"),
    ).toBe(true);
  });

  it("previews the script, then creates the app and navigates to it", async () => {
    const { request } = renderWithSession(
      <>
        <CreateApp />
        <LocationProbe />
      </>,
      {
        safetyMode: "write",
        fixtures: { "/templates/preview": preview, "/apps/create": { generation: 1 } },
      },
    );
    fillForm();
    fireEvent.click(screen.getByRole("button", { name: "Review & create" }));
    expect(await screen.findByText("Review new app")).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/templates/preview", {
      bundle: { "app.seed.rhai": btoa(script) },
    });
    // The preview inventory lists the declared resource.
    expect(screen.getByText("web")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Create app" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/create", {
        app: "shop",
        bundle: { "app.seed.rhai": btoa(script) },
      }),
    );
    await waitFor(() =>
      expect(screen.getByTestId("pathname").textContent).toBe("/apps/shop"),
    );
  });

  it("blocks creation when the preview reports a script error", async () => {
    renderWithSession(<CreateApp />, {
      safetyMode: "write",
      fixtures: {
        "/templates/preview": { ...preview, script_error: "parse error at line 1" },
      },
    });
    fillForm();
    fireEvent.click(screen.getByRole("button", { name: "Review & create" }));
    expect(await screen.findByText("parse error at line 1")).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Create app" }).hasAttribute("disabled"),
    ).toBe(true);
  });

  // spec: UI#definition-forms
  it("creates an app from a GitHub folder with the files and commit it reviewed", async () => {
    const url = "https://github.com/org/repo/tree/main/apps/shop";
    const files = { "app.seed.rhai": btoa(script) };
    const origin = { url, revision: "3e1f2a9" };
    const { request } = renderWithSession(<CreateApp />, {
      safetyMode: "write",
      fixtures: {
        "/github/folder": { bundle: files, origin },
        "/templates/preview": preview,
      },
    });
    fireEvent.change(screen.getByLabelText(/App name/), { target: { value: "shop" } });
    fireEvent.click(screen.getByRole("button", { name: "GitHub folder" }));
    fireEvent.change(screen.getByLabelText("GitHub folder URL"), { target: { value: url } });
    fireEvent.click(screen.getByRole("button", { name: "Review & create" }));
    expect(await screen.findByText("3e1f2a9")).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/github/folder", { url });
    expect(request).toHaveBeenCalledWith("/templates/preview", { bundle: files, origin });
    fireEvent.click(screen.getByRole("button", { name: "Create app" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/create", { app: "shop", bundle: files, origin }),
    );
    expect(request.mock.calls.filter((c) => c[0] === "/github/folder")).toHaveLength(1);
  });

  // spec: UI#definition-forms
  it("will not review a bare tag, which has no repository to complete it", () => {
    renderWithSession(<CreateApp />, { safetyMode: "write" });
    fireEvent.change(screen.getByLabelText(/App name/), { target: { value: "shop" } });
    fireEvent.click(screen.getByRole("button", { name: "Reference" }));
    const input = screen.getByLabelText("Reference");
    fireEvent.change(input, { target: { value: "1.0" } });
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(screen.getByRole("button", { name: "Review & create" }).hasAttribute("disabled")).toBe(
      true,
    );
  });

  // spec: UI#definition-forms
  it("creates an app from a reference, showing it before applying", async () => {
    const { request } = renderWithSession(<CreateApp />, {
      safetyMode: "write",
      fixtures: { "/templates/preview": preview },
    });
    fireEvent.change(screen.getByLabelText(/App name/), { target: { value: "shop" } });
    fireEvent.click(screen.getByRole("button", { name: "Reference" }));
    fireEvent.change(screen.getByLabelText("Reference"), {
      target: { value: "ghcr.io/org/shop-def:1.0" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Review & create" }));
    expect(await screen.findByText("ghcr.io/org/shop-def:1.0")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Create app" }));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/apps/create", {
        app: "shop",
        reference: "ghcr.io/org/shop-def:1.0",
      }),
    );
  });

  // spec: UI#definition-forms
  it("creates an app from the files the web interface reads out of an archive", async () => {
    const bundle = { "app.seed.rhai": btoa(script), "assets/blob.bin": btoa("\xff\xfe") };
    const { request } = renderWithSession(<CreateApp />, {
      safetyMode: "write",
      fixtures: { "/archive/unpack": { bundle }, "/templates/preview": preview },
    });
    fireEvent.change(screen.getByLabelText(/App name/), { target: { value: "shop" } });
    fireEvent.click(screen.getByRole("button", { name: "Archive" }));
    fireEvent.change(screen.getByLabelText("Definition archive"), {
      target: { files: [new File([new Uint8Array([0x1f, 0x8b, 1])], "shop.tar.gz")] },
    });
    expect(await screen.findByText("assets/blob.bin")).toBeTruthy();
    expect(request).toHaveBeenCalledWith("/archive/unpack", { archive: btoa("\x1f\x8b\x01") });
    fireEvent.click(screen.getByRole("button", { name: "Review & create" }));
    await waitFor(() => expect(request).toHaveBeenCalledWith("/templates/preview", { bundle }));
  });

  // spec: UI#definition-forms
  it("keeps the archive chosen last when an earlier one is read after it", async () => {
    let releaseFirst: (v: unknown) => void = () => {};
    const first = new Promise((resolve) => {
      releaseFirst = resolve;
    });
    const later = { bundle: { "app.seed.rhai": btoa("// later") } };
    const { request } = renderWithSession(<CreateApp />, {
      safetyMode: "write",
      fixtures: {
        "/archive/unpack": (params: unknown) =>
          (params as { archive: string }).archive === btoa("first")
            ? first.then(() => ({ bundle: { "old.rhai": btoa("// first") } }))
            : later,
        "/templates/preview": preview,
      },
    });
    fireEvent.change(screen.getByLabelText(/App name/), { target: { value: "shop" } });
    fireEvent.click(screen.getByRole("button", { name: "Archive" }));
    const input = screen.getByLabelText("Definition archive");
    fireEvent.change(input, { target: { files: [new File(["first"], "first.tar.gz")] } });
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/archive/unpack", { archive: btoa("first") }),
    );
    fireEvent.change(input, { target: { files: [new File(["second"], "second.tar.gz")] } });
    expect(await screen.findByText("app.seed.rhai")).toBeTruthy();
    releaseFirst(undefined);
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByText("old.rhai")).toBeNull();
    expect(screen.getByText("app.seed.rhai")).toBeTruthy();
  });

  // spec: UI#definition-forms
  it("refuses an archive too large to send without reading it", async () => {
    const { request } = renderWithSession(<CreateApp />, { safetyMode: "write" });
    fireEvent.change(screen.getByLabelText(/App name/), { target: { value: "shop" } });
    fireEvent.click(screen.getByRole("button", { name: "Archive" }));
    const huge = new File(["x"], "huge.tar.gz");
    Object.defineProperty(huge, "size", { value: 200 * 1024 * 1024 });
    fireEvent.change(screen.getByLabelText("Definition archive"), { target: { files: [huge] } });
    expect(await screen.findByText(/larger than any definition archive/)).toBeTruthy();
    expect(request.mock.calls.filter((c) => c[0] === "/archive/unpack")).toHaveLength(0);
  });

  // spec: UI#definition-forms
  it("says why an archive is refused and sends nothing", async () => {
    const { request } = renderWithSession(<CreateApp />, {
      safetyMode: "write",
      fixtures: {
        "/archive/unpack": {
          ok: false,
          error: { code: "bundle_invalid", message: "bundle archive is unreadable" },
        },
      },
    });
    fireEvent.change(screen.getByLabelText(/App name/), { target: { value: "shop" } });
    fireEvent.click(screen.getByRole("button", { name: "Archive" }));
    fireEvent.change(screen.getByLabelText("Definition archive"), {
      target: { files: [new File(["app.volume();"], "app.seed.rhai")] },
    });
    expect(await screen.findByText(/bundle archive is unreadable/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Review & create" }).hasAttribute("disabled")).toBe(
      true,
    );
    expect(request.mock.calls.filter((c) => c[0] === "/templates/preview")).toHaveLength(0);
  });
});
