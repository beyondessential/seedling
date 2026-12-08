import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { Link, Route, Routes } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import { renderWithSession } from "../test/harness";
import type { CanopyStatus } from "../lib/types";
import Canopy from "./Canopy";

const SERVER_ID = "5f0c2a9e-7d41-4b8e-9a63-2c1e0f8b7d52";

const enrolled: CanopyStatus = {
  state: "enrolled",
  server_id: SERVER_ID,
  device_id: "0d9a3f2c-1b4e-4c8a-9e7f-6a5b4c3d2e1f",
  api_url: "https://canopy.example.invalid",
  enrolled_at: "2026-11-30T09:42:00Z",
  last_contact: "2026-11-30T10:58:00Z",
  last_reports: {
    seedling: { at: "2026-11-30T10:58:00Z", ok: true },
    host: { at: "2026-11-30T10:58:01Z", ok: true },
  },
  applications: [],
};

const notEnrolled: CanopyStatus = {
  state: "not_enrolled",
  server_id: null,
  device_id: null,
  api_url: null,
  enrolled_at: null,
  last_contact: null,
  last_reports: null,
  applications: [],
};

const unreadable: CanopyStatus = { ...notEnrolled, state: "unreadable" };

const button = (name: string) =>
  screen.getByRole("button", { name }) as HTMLButtonElement;

function statusCalls(request: { mock: { calls: unknown[][] } }) {
  return request.mock.calls.filter(([method]) => method === "/canopy/status").length;
}

function fillForm(field: string, value: string, passphrase: string) {
  const dialog = screen.getByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText(field), { target: { value } });
  fireEvent.change(within(dialog).getByLabelText("Passphrase"), {
    target: { value: passphrase },
  });
  return dialog;
}

describe("Canopy", () => {
  // spec: UI#canopy
  it("shows the registration of an enrolled host", async () => {
    renderWithSession(<Canopy />, { fixtures: { "/canopy/status": enrolled } });
    expect(await screen.findByText("enrolled")).toBeTruthy();
    expect(screen.getByText(SERVER_ID)).toBeTruthy();
    expect(screen.getByText("https://canopy.example.invalid")).toBeTruthy();
    const enrolledRow = screen.getByText("Enrolled").closest("tr")!;
    expect(
      within(enrolledRow).getByText(new Date("2026-11-30T09:42:00Z").toLocaleString()),
    ).toBeTruthy();
    expect(screen.getByText("Last contact")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Export" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Unenrol" })).toBeTruthy();
  });

  // spec: UI#canopy
  it("shows the latest report of each source and every Canopy application with its app", async () => {
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": {
          ...enrolled,
          last_reports: {
            ...enrolled.last_reports!,
            sources: {
              tamanu: { at: "2026-11-30T10:58:02Z", ok: false, error: "canopy refused it" },
            },
          },
          applications: [
            { app: "central", type: "tamanu", key: "central" },
            { app: "central", type: "postgres", key: "central/postgres" },
          ],
        },
      },
    });
    expect(await screen.findByText("Report for tamanu")).toBeTruthy();
    expect(screen.getByText("canopy refused it")).toBeTruthy();
    expect(screen.getByText("postgres")).toBeTruthy();
    expect(screen.getAllByRole("link", { name: "central" })).toHaveLength(2);
  });

  // spec: UI#canopy
  it("says the host is not enrolled, with nothing to export or unenrol", async () => {
    renderWithSession(<Canopy />, { fixtures: { "/canopy/status": notEnrolled } });
    expect(await screen.findByText("not enrolled")).toBeTruthy();
    expect(
      screen.getByText("Canopy features are off until this host is enrolled."),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Export" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Unenrol" })).toBeNull();
  });

  // spec: UI#canopy
  it("shows the outcome and time of the latest Seedling and host reports", async () => {
    renderWithSession(<Canopy />, { fixtures: { "/canopy/status": enrolled } });
    const seedling = (await screen.findByText("Seedling report")).closest("tr")!;
    expect(within(seedling).getByText("ok")).toBeTruthy();
    expect(
      within(seedling).getByText(new Date("2026-11-30T10:58:00Z").toLocaleString()),
    ).toBeTruthy();
    const host = screen.getByText("Host report").closest("tr")!;
    expect(within(host).getByText("ok")).toBeTruthy();
    expect(
      within(host).getByText(new Date("2026-11-30T10:58:01Z").toLocaleString()),
    ).toBeTruthy();
  });

  // spec: UI#canopy
  it("shows the error from a failed report beside the report it belongs to", async () => {
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": {
          ...enrolled,
          last_reports: {
            seedling: { at: "2026-11-30T10:58:00Z", ok: true },
            host: { at: "2026-11-30T10:58:01Z", ok: false, error: "canopy returned 401" },
          },
        },
      },
    });
    const host = (await screen.findByText("Host report")).closest("tr")!;
    expect(within(host).getByText("failed")).toBeTruthy();
    const error = screen.getByText("canopy returned 401").closest("tr")!;
    expect(error.previousElementSibling).toBe(host);
    expect(screen.getAllByText("Error")).toHaveLength(1);
    const seedling = screen.getByText("Seedling report").closest("tr")!;
    expect(within(seedling).getByText("ok")).toBeTruthy();
  });

  // spec: UI#canopy
  it("shows a report not yet attempted as missing, not as failed", async () => {
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": {
          ...enrolled,
          last_reports: { seedling: { at: "2026-11-30T10:58:00Z", ok: true }, host: null },
        },
      },
    });
    const host = (await screen.findByText("Host report")).closest("tr")!;
    expect(within(host).getByText("—")).toBeTruthy();
    expect(within(host).queryByText("failed")).toBeNull();
  });

  // spec: UI#canopy
  it("lists each app relying on Canopy with its type, linked to the app", async () => {
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": {
          ...notEnrolled,
          applications: [
            { app: "central", type: "tamanu-central" },
            { app: "facility-1", type: "tamanu-facility" },
          ],
        },
      },
    });
    const link = await screen.findByRole("link", { name: "central" });
    expect(link.getAttribute("href")).toBe("/apps/central");
    expect(screen.getByText("tamanu-central")).toBeTruthy();
    expect(screen.getByRole("link", { name: "facility-1" })).toBeTruthy();
    expect(screen.getByText("tamanu-facility")).toBeTruthy();
  });

  it("says so when no app relies on Canopy", async () => {
    renderWithSession(<Canopy />, { fixtures: { "/canopy/status": enrolled } });
    expect(await screen.findByText("No apps rely on Canopy.")).toBeTruthy();
  });

  // spec: UI#canopy
  it.each([
    ["read", true],
    ["write", false],
  ] as const)(
    "on a host not enrolled, in %s mode, has enrol and import disabled: %s",
    async (safetyMode, disabled) => {
      renderWithSession(<Canopy />, {
        fixtures: { "/canopy/status": notEnrolled },
        safetyMode,
      });
      await screen.findByText("not enrolled");
      expect(button("Enrol").disabled).toBe(disabled);
      expect(button("Import").disabled).toBe(disabled);
    },
  );

  // spec: UI#canopy, UI#guarded-controls
  it.each([
    ["write", true],
    ["dangerous", false],
  ] as const)(
    "on an enrolled host, in %s mode, has every registration control disabled: %s",
    async (safetyMode, disabled) => {
      renderWithSession(<Canopy />, {
        fixtures: { "/canopy/status": enrolled },
        safetyMode,
      });
      await screen.findByText(SERVER_ID);
      for (const name of ["Enrol", "Import", "Export", "Unenrol"]) {
        expect(button(name).disabled).toBe(disabled);
      }
    },
  );

  // spec: UI#canopy, UI#guarded-controls
  it.each([
    ["write", true],
    ["dangerous", false],
  ] as const)(
    "on a host whose registration cannot be read, in %s mode, has enrol, import and unenrol disabled: %s",
    async (safetyMode, disabled) => {
      renderWithSession(<Canopy />, {
        fixtures: { "/canopy/status": unreadable },
        safetyMode,
      });
      await screen.findByText("This host holds a registration that cannot be read.");
      expect(screen.getByText("unreadable")).toBeTruthy();
      for (const name of ["Enrol", "Import", "Unenrol"]) {
        expect(button(name).disabled).toBe(disabled);
      }
      expect(screen.queryByRole("button", { name: "Export" })).toBeNull();
    },
  );

  // spec: UI#canopy
  it("asks to confirm replacing a registration that cannot be read", async () => {
    const { request } = renderWithSession(<Canopy />, {
      fixtures: { "/canopy/status": unreadable, "/canopy/enrol": { server_id: "other" } },
      safetyMode: "dangerous",
    });
    fireEvent.click(await screen.findByRole("button", { name: "Enrol" }));
    const form = fillForm("Enrolment ticket", "dGlja2V0", "secret");
    fireEvent.click(within(form).getByRole("button", { name: "Enrol" }));

    const confirm = await screen.findByRole("dialog", {
      name: "Replace this host's enrolment?",
    });
    expect(
      within(confirm).getByText(
        "This replaces the registration this host holds, which cannot be read.",
      ),
    ).toBeTruthy();
    expect(request.mock.calls.some(([m]) => m === "/canopy/enrol")).toBe(false);
    fireEvent.click(within(confirm).getByRole("button", { name: "Enrol" }));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/canopy/enrol",
        { ticket: "dGlja2V0", passphrase: "secret" },
      ]),
    );
  });

  // spec: UI#canopy
  it("enrols a host that is not enrolled without asking to confirm", async () => {
    const { request } = renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": notEnrolled,
        "/canopy/enrol": { server_id: SERVER_ID },
      },
      safetyMode: "write",
    });
    fireEvent.click(await screen.findByRole("button", { name: "Enrol" }));
    const dialog = fillForm("Enrolment ticket", "  dGlja2V0\n", "correct horse");
    expect(within(dialog).getByLabelText("Passphrase").getAttribute("type")).toBe(
      "password",
    );
    const before = statusCalls(request);
    fireEvent.click(within(dialog).getByRole("button", { name: "Enrol" }));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/canopy/enrol",
        { ticket: "dGlja2V0", passphrase: "correct horse" },
      ]),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.queryByText(/Replace this host/)).toBeNull();
    await waitFor(() => expect(statusCalls(request)).toBeGreaterThan(before));
  });

  // spec: UI#canopy
  it("imports a registration onto a host that is not enrolled", async () => {
    const { request } = renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": notEnrolled,
        "/canopy/import": { server_id: SERVER_ID },
      },
      safetyMode: "write",
    });
    fireEvent.click(await screen.findByRole("button", { name: "Import" }));
    const dialog = fillForm("Export", "ZXhwb3J0", "tQ2rK9vX");
    expect(within(dialog).getByLabelText("Passphrase").getAttribute("type")).toBe(
      "password",
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Import" }));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual([
        "/canopy/import",
        { export: "ZXhwb3J0", passphrase: "tQ2rK9vX" },
      ]),
    );
  });

  // spec: UI#canopy
  it.each([
    ["Enrol", "Enrolment ticket", "/canopy/enrol", "ticket"],
    ["Import", "Export", "/canopy/import", "export"],
  ])(
    "asks to confirm, naming the server replaced, before %s over an enrolment",
    async (verb, field, method, param) => {
      const { request } = renderWithSession(<Canopy />, {
        fixtures: { "/canopy/status": enrolled, [method]: { server_id: "other" } },
        safetyMode: "dangerous",
      });
      fireEvent.click(await screen.findByRole("button", { name: verb }));
      const form = fillForm(field, "YmxvYg==", "secret");
      fireEvent.click(within(form).getByRole("button", { name: verb }));

      const confirm = await screen.findByRole("dialog", {
        name: "Replace this host's enrolment?",
      });
      expect(within(confirm).getByText(SERVER_ID)).toBeTruthy();
      expect(request.mock.calls.some(([m]) => m === method)).toBe(false);

      fireEvent.click(within(confirm).getByRole("button", { name: "Cancel" }));
      await waitFor(() =>
        expect(
          screen.queryByRole("dialog", { name: "Replace this host's enrolment?" }),
        ).toBeNull(),
      );
      expect(request.mock.calls.some(([m]) => m === method)).toBe(false);

      fireEvent.click(within(form).getByRole("button", { name: verb }));
      const again = await screen.findByRole("dialog", {
        name: "Replace this host's enrolment?",
      });
      fireEvent.click(within(again).getByRole("button", { name: verb }));
      await waitFor(() =>
        expect(request.mock.calls).toContainEqual([
          method,
          { [param]: "YmxvYg==", passphrase: "secret" },
        ]),
      );
    },
  );

  // spec: UI#canopy
  it("shows an enrolment Canopy refuses inside the form, which stays open", async () => {
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": notEnrolled,
        "/canopy/enrol": {
          ok: false,
          error: { code: "canopy_refused", message: "ticket already used" },
        },
      },
      safetyMode: "write",
    });
    fireEvent.click(await screen.findByRole("button", { name: "Enrol" }));
    const dialog = fillForm("Enrolment ticket", "dGlja2V0", "pw");
    fireEvent.click(within(dialog).getByRole("button", { name: "Enrol" }));
    expect(
      await within(dialog).findByText(/\[canopy_refused\] ticket already used/),
    ).toBeTruthy();
    expect(screen.getByRole("dialog", { name: "Enrol in Canopy" })).toBeTruthy();
  });

  // spec: UI#canopy
  it("asks to confirm unenrolling, saying what it does, then unenrols", async () => {
    const { request } = renderWithSession(<Canopy />, {
      fixtures: { "/canopy/status": enrolled, "/canopy/unenrol": {} },
      safetyMode: "dangerous",
    });
    fireEvent.click(await screen.findByRole("button", { name: "Unenrol" }));
    const dialog = await screen.findByRole("dialog", { name: "Unenrol this host?" });
    expect(
      within(dialog).getByText(
        /Apps relying on Canopy will be faulted, and no certificate will be obtained or renewed through Canopy until the host is enrolled again\./,
      ),
    ).toBeTruthy();
    expect(request.mock.calls.some(([m]) => m === "/canopy/unenrol")).toBe(false);
    fireEvent.click(within(dialog).getByRole("button", { name: "Unenrol" }));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual(["/canopy/unenrol", {}]),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("shows a failed unenrolment inside the confirmation", async () => {
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": enrolled,
        "/canopy/unenrol": { ok: false, error: { code: "not_enrolled", message: "not enrolled" } },
      },
      safetyMode: "dangerous",
    });
    fireEvent.click(await screen.findByRole("button", { name: "Unenrol" }));
    const dialog = await screen.findByRole("dialog", { name: "Unenrol this host?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Unenrol" }));
    expect(await within(dialog).findByText(/\[not_enrolled\]/)).toBeTruthy();
  });

  // spec: UI#canopy
  it("shows the export and its passphrase apart, each with a copy control", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": enrolled,
        "/canopy/export": { export: "ZXhwb3J0LWJsb2I=", passphrase: "tQ2rK9vXhP0mWb7s" },
      },
      safetyMode: "dangerous",
    });
    fireEvent.click(await screen.findByRole("button", { name: "Export" }));
    const dialog = await screen.findByRole("dialog", { name: "Registration export" });
    expect((within(dialog).getByLabelText("Passphrase") as HTMLInputElement).value).toBe(
      "tQ2rK9vXhP0mWb7s",
    );
    expect((within(dialog).getByLabelText("Export") as HTMLTextAreaElement).value).toBe(
      "ZXhwb3J0LWJsb2I=",
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Copy passphrase" }));
    expect(writeText).toHaveBeenLastCalledWith("tQ2rK9vXhP0mWb7s");
    fireEvent.click(within(dialog).getByRole("button", { name: "Copy export" }));
    expect(writeText).toHaveBeenLastCalledWith("ZXhwb3J0LWJsb2I=");
  });

  // spec: UI#canopy
  it("forgets the export passphrase once the operator leaves the view", async () => {
    const passphrase = "tQ2rK9vXhP0mWb7s";
    renderWithSession(
      <Routes>
        <Route path="/canopy" element={<Canopy />} />
        <Route path="/apps/:name" element={<Link to="/canopy">back</Link>} />
      </Routes>,
      {
        route: "/canopy",
        fixtures: {
          "/canopy/status": {
            ...enrolled,
            applications: [{ app: "central", type: "tamanu-central" }],
          },
          "/canopy/export": { export: "ZXhwb3J0", passphrase },
        },
        safetyMode: "dangerous",
      },
    );
    fireEvent.click(await screen.findByRole("button", { name: "Export" }));
    await screen.findByDisplayValue(passphrase);

    fireEvent.click(screen.getByRole("link", { name: "central", hidden: true }));
    fireEvent.click(await screen.findByRole("link", { name: "back" }));
    await screen.findByText(SERVER_ID);

    expect(screen.queryByDisplayValue(passphrase)).toBeNull();
    for (const storage of [localStorage, sessionStorage]) {
      for (let i = 0; i < storage.length; i++) {
        expect(storage.getItem(storage.key(i)!)).not.toContain(passphrase);
      }
    }
  });

  it("shows a failed export on the page", async () => {
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": enrolled,
        "/canopy/export": { ok: false, error: { code: "internal", message: "key unreadable" } },
      },
      safetyMode: "dangerous",
    });
    fireEvent.click(await screen.findByRole("button", { name: "Export" }));
    expect(await screen.findByText(/key unreadable/)).toBeTruthy();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows an error alert when the status query fails", async () => {
    renderWithSession(<Canopy />, {
      fixtures: {
        "/canopy/status": {
          ok: false,
          error: { code: "internal", message: "registration unreadable" },
        },
      },
    });
    expect(await screen.findByText(/registration unreadable/)).toBeTruthy();
  });
});
