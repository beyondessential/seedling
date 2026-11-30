import { screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderWithSession } from "../test/harness";
import Host, { formatUptime } from "./Host";

const status = (secret_key: string) => ({
  hostname: "host-01",
  version: "0.12.0",
  uptime_secs: 3 * 86400 + 4 * 3600,
  spki_fingerprint: "SHA256:abc",
  secret_key,
});

describe("Host", () => {
  // spec: UI#operator-capabilities
  it("shows the host's status", async () => {
    renderWithSession(<Host />, { fixtures: { "/server/status": status("sealed") } });
    expect(await screen.findByText("host-01")).toBeTruthy();
    expect(screen.getByText("0.12.0")).toBeTruthy();
    expect(screen.getByText("3d 4h")).toBeTruthy();
    expect(screen.getByText("SHA256:abc")).toBeTruthy();
  });

  // spec: UI#operator-capabilities
  it("shows a sealed key without a warning", async () => {
    renderWithSession(<Host />, { fixtures: { "/server/status": status("sealed") } });
    expect(await screen.findByText("Sealed to the TPM")).toBeTruthy();
    expect(screen.queryByText("unsealed")).toBeNull();
  });

  // spec: UI#operator-capabilities
  it("flags a key left unsealed for lack of a TPM", async () => {
    renderWithSession(<Host />, { fixtures: { "/server/status": status("unsealed") } });
    expect(await screen.findByText("unsealed")).toBeTruthy();
    expect(screen.getByText("The host has no TPM")).toBeTruthy();
  });

  // spec: UI#operator-capabilities
  it("flags a key left unsealed by the opt-out", async () => {
    renderWithSession(<Host />, { fixtures: { "/server/status": status("opted_out") } });
    expect(await screen.findByText("unsealed")).toBeTruthy();
    expect(screen.getByText("--without-tpm")).toBeTruthy();
  });

  it("shows an unrecognised key form as missing, not as no TPM", async () => {
    renderWithSession(<Host />, { fixtures: { "/server/status": status("escrowed") } });
    expect(await screen.findByText("—")).toBeTruthy();
    expect(screen.queryByText("unsealed")).toBeNull();
    expect(screen.queryByText("The host has no TPM")).toBeNull();
  });

  it("shows an error rather than an empty table when the read fails", async () => {
    renderWithSession(<Host />, {
      fixtures: {
        "/server/status": { ok: false, error: { code: "internal", message: "db exploded" } },
      },
    });
    expect(await screen.findByText(/db exploded/)).toBeTruthy();
    expect(screen.queryByText("Secret key")).toBeNull();
  });

  it("formats uptime to its two largest units", () => {
    expect(formatUptime(42)).toBe("42s");
    expect(formatUptime(125)).toBe("2m");
    expect(formatUptime(3 * 3600 + 5 * 60)).toBe("3h 5m");
    expect(formatUptime(2 * 86400 + 3600)).toBe("2d 1h");
  });
});
