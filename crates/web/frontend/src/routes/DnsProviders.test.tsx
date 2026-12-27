import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderWithSession } from "../test/harness";
import type { TlsDnsProvider } from "../lib/types";
import DnsProviders from "./DnsProviders";

const provider: TlsDnsProvider = {
  name: "r53-main",
  kind: "route53",
  created_at: 1_780_000_000,
  updated_at: 1_780_000_600,
  zones: ["example.com", "example.net"],
};
const fixtures = { "/tls/dns-providers/list": { providers: [provider] } };

function rowFor(text: string): HTMLElement {
  return screen.getByText(text).closest("tr") as HTMLElement;
}

async function addProvider() {
  fireEvent.click(await screen.findByRole("button", { name: "Add" }));
  fireEvent.change(await screen.findByLabelText("Name"), { target: { value: "ops-account" } });
  fireEvent.change(screen.getByLabelText("Access key ID"), { target: { value: "AKIAEXAMPLE" } });
  fireEvent.change(screen.getByLabelText("Secret access key"), { target: { value: "s3cr3t" } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
}

// spec: UI#certificates
describe("DNS providers", () => {
  it("lists each provider by name and kind", async () => {
    renderWithSession(<DnsProviders />, { fixtures });
    await screen.findByText("r53-main");
    expect(within(rowFor("r53-main")).getByText("route53")).toBeTruthy();
  });

  it("shows the zones read from each provider", async () => {
    renderWithSession(<DnsProviders />, {
      fixtures: {
        "/tls/dns-providers/list": {
          providers: [
            provider,
            { ...provider, name: "lab-account", zones: null },
            { ...provider, name: "bare-account", zones: [] },
          ],
        },
      },
    });
    await screen.findByText("r53-main");
    expect(within(rowFor("r53-main")).getByText("example.com")).toBeTruthy();
    expect(within(rowFor("r53-main")).getByText("example.net")).toBeTruthy();
    expect(within(rowFor("lab-account")).getByText("not read")).toBeTruthy();
    expect(within(rowFor("bare-account")).getByText("none")).toBeTruthy();
  });

  it("says when there are none", async () => {
    renderWithSession(<DnsProviders />, {
      fixtures: { "/tls/dns-providers/list": { providers: [] } },
    });
    expect(
      await screen.findByText("No DNS providers configured. Add one to enable ACME DNS-01."),
    ).toBeTruthy();
  });

  it("does not report none when they cannot be read", async () => {
    renderWithSession(<DnsProviders />, {
      fixtures: {
        "/tls/dns-providers/list": {
          ok: false,
          error: { code: "internal", message: "providers broke" },
        },
      },
    });
    expect(await screen.findByText(/providers broke/)).toBeTruthy();
    expect(screen.queryByText(/No DNS providers configured/)).toBeNull();
  });

  it("does not offer adding in read mode", async () => {
    renderWithSession(<DnsProviders />, { fixtures });
    expect(await screen.findByRole("button", { name: "Add" })).toHaveProperty("disabled", true);
  });

  it("adds a Route 53 DNS provider", async () => {
    const { request } = renderWithSession(<DnsProviders />, {
      fixtures: { ...fixtures, "/tls/dns-providers/upsert": {} },
      safetyMode: "write",
    });

    await addProvider();

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/dns-providers/upsert", {
        name: "ops-account",
        kind: "route53",
        config: {
          access_key_id: "AKIAEXAMPLE",
          secret_access_key: "s3cr3t",
          region: "us-east-1",
        },
      });
    });
    await waitFor(() =>
      expect(request.mock.calls.filter(([m]) => m === "/tls/dns-providers/list")).toHaveLength(2),
    );
  });

  it("deletes a DNS provider after confirmation in dangerous mode", async () => {
    const { request } = renderWithSession(<DnsProviders />, {
      fixtures,
      safetyMode: "dangerous",
    });

    await screen.findByText("r53-main");
    fireEvent.click(within(rowFor("r53-main")).getByRole("button"));

    expect(await screen.findByText("Delete DNS provider")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/dns-providers/delete", {
        name: "r53-main",
      });
    });
  });
});
