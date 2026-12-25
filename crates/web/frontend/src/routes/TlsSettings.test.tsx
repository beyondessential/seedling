import { fireEvent, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderWithSession } from "../test/harness";
import type { TlsSettings as Settings } from "../lib/types";
import TlsSettings from "./TlsSettings";

const settings: Settings = {
  contact_email: "ops@example.com",
  cert_profile: null,
  updated_at: 1_780_000_000,
};
const fixtures = { "/tls/settings/get": settings };

// spec: UI#certificates
describe("TLS settings", () => {
  it("shows the contact email and the profile in force", async () => {
    renderWithSession(<TlsSettings />, { fixtures });
    expect(await screen.findByText("ops@example.com")).toBeTruthy();
    expect(
      screen.getByText("default (CA picks the profile, ~90 days at Let's Encrypt)"),
    ).toBeTruthy();
  });

  it("says when there is no contact email", async () => {
    renderWithSession(<TlsSettings />, {
      fixtures: { "/tls/settings/get": { ...settings, contact_email: "" } },
    });
    expect(await screen.findByText("not set")).toBeTruthy();
  });

  it("shows no settings when they cannot be read", async () => {
    renderWithSession(<TlsSettings />, {
      fixtures: {
        "/tls/settings/get": { ok: false, error: { code: "internal", message: "settings broke" } },
      },
    });
    expect(await screen.findByText(/settings broke/)).toBeTruthy();
    expect(screen.queryByText("not set")).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit" })).toBeNull();
  });

  it("does not offer editing in read mode", async () => {
    renderWithSession(<TlsSettings />, { fixtures });
    expect(await screen.findByRole("button", { name: "Edit" })).toHaveProperty("disabled", true);
  });

  it("saves TLS settings with the short-lived profile", async () => {
    const { request } = renderWithSession(<TlsSettings />, {
      fixtures,
      safetyMode: "write",
    });

    fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
    const email = await screen.findByLabelText("Contact email");
    fireEvent.change(email, { target: { value: " new-ops@example.com " } });
    fireEvent.click(screen.getByLabelText(/short-lived \(~6-day\) certificates/));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/settings/set", {
        contact_email: "new-ops@example.com",
        cert_profile: "shortlived",
      });
    });
  });
});
