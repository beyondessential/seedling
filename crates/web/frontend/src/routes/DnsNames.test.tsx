import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { ReactElement } from "react";
import { describe, expect, it } from "vitest";
import { renderWithSession } from "../test/harness";
import type { CanopyDnsName, CanopyDnsStatus, CanopyStatus, HostStatus } from "../lib/types";
import Canopy from "./Canopy";
import DnsNames from "./DnsNames";

const enrolled: CanopyStatus = {
  state: "enrolled",
  server_id: "5f0c2a9e-7d41-4b8e-9a63-2c1e0f8b7d52",
  device_id: "0d9a3f2c-1b4e-4c8a-9e7f-6a5b4c3d2e1f",
  api_url: "https://canopy.example.invalid",
  enrolled_at: "2026-11-30T09:42:00Z",
  last_contact: "2026-11-30T10:58:00Z",
  last_reports: null,
  applications: [],
};

const notEnrolled: CanopyStatus = {
  ...enrolled,
  state: "not_enrolled",
  server_id: null,
  device_id: null,
  api_url: null,
  enrolled_at: null,
  last_contact: null,
};

const AT = "2026-12-03T08:00:00Z";

function name(hostname: string, overrides: Partial<CanopyDnsName> = {}): CanopyDnsName {
  return {
    hostname,
    apps: ["shop"],
    site_ingresses: [],
    state: "published",
    held: true,
    accepted: {
      addresses: ["203.0.113.24"],
      application_type: "tamanu",
      at: AT,
      published: true,
    },
    last_attempt: { at: AT, withdrawal: false, outcome: "accepted", reason: null },
    next_attempt: null,
    ...overrides,
  };
}

const sevenAccepted = ["g", "f", "e", "d", "c", "b", "a"].map((l) => name(`${l}.example.org`));

function dnsStatus(overrides: Partial<CanopyDnsStatus> = {}): CanopyDnsStatus {
  return {
    enabled: true,
    addresses: [
      { address: "203.0.113.24", mismatched: true },
      { address: "2001:db8:4a::10", mismatched: false },
    ],
    updated_at: AT,
    names: [
      ...sevenAccepted,
      name("fhir.example.org", {
        state: "pending",
        held: false,
        accepted: null,
        last_attempt: null,
      }),
      name("reports.example.net", {
        state: "refused",
        held: false,
        accepted: null,
        last_attempt: {
          at: AT,
          withdrawal: false,
          outcome: "refused",
          reason: "not within a domain of the group",
        },
        next_attempt: "2026-12-03T09:00:00Z",
      }),
    ],
    ...overrides,
  };
}

const host: HostStatus = {
  checked_at: AT,
  facts: { wanIpv4: "198.51.100.7" },
  checks: [],
};

function render(
  options: {
    registration?: CanopyStatus;
    dns?: CanopyDnsStatus;
    safetyMode?: "read" | "write" | "dangerous";
    page?: ReactElement;
  } = {},
) {
  const dns = options.dns ?? dnsStatus();
  return renderWithSession(options.page ?? <DnsNames />, {
    safetyMode: options.safetyMode ?? "read",
    fixtures: {
      "/canopy/status": options.registration ?? enrolled,
      "/canopy/dns/status": dns,
      "/canopy/dns/set": dns,
      "/canopy/dns/retry": dns,
      "/canopy/dns/suggest": { public: ["198.51.100.7"], local: ["192.168.10.5"] },
      "/server/host": host,
    },
  });
}

const button = (name: string, root: HTMLElement = document.body) =>
  within(root).getByRole("button", { name }) as HTMLButtonElement;

describe("Canopy DNS names", () => {
  // spec: UI#dns-names
  it("shows each hostname with its state, apps, accepted addresses and reason", async () => {
    render();
    expect(await screen.findByText("Addresses")).toBeTruthy();
    // The host's public address comes from a query of its own, which may
    // answer after the DNS names do.
    expect(await screen.findByText("public address is 198.51.100.7")).toBeTruthy();
    const refused = screen.getByText("reports.example.net").closest("tr")!;
    expect(within(refused).getByText("refused")).toBeTruthy();
    expect(within(refused).getByText("not within a domain of the group")).toBeTruthy();
    expect(within(refused).getByRole("button", { name: "Retry reports.example.net" })).toBeTruthy();
    const pending = screen.getByText("fhir.example.org").closest("tr")!;
    expect(within(pending).getAllByText("none")).toHaveLength(2);
    const published = screen.getByText("a.example.org").closest("tr")!;
    expect(within(published).getByText("203.0.113.24")).toBeTruthy();
    expect(within(published).getByText("shop")).toBeTruthy();
  });

  // spec: UI#dns-names
  it("shows the site ingresses declaring a hostname beside its apps", async () => {
    render({
      dns: dnsStatus({
        names: [
          name("both.example.org", { site_ingresses: ["shop-alias"] }),
          name("old.example.org", { apps: [], site_ingresses: ["old-portal"] }),
          name("gone.example.org", { apps: [], state: "withdrawing" }),
        ],
      }),
    });
    const both = (await screen.findByText("both.example.org")).closest("tr")!;
    expect(within(both).getByRole("link", { name: "shop" }).getAttribute("href")).toBe("/apps/shop");
    expect(
      within(both).getByRole("link", { name: "site: shop-alias" }).getAttribute("href"),
    ).toBe("/ingresses");
    const old = screen.getByText("old.example.org").closest("tr")!;
    expect(within(old).getByText("site: old-portal")).toBeTruthy();
    expect(within(old).queryByText("none")).toBeNull();
    const gone = screen.getByText("gone.example.org").closest("tr")!;
    expect(within(gone).getByText("none")).toBeTruthy();
  });

  // spec: UI#dns-names
  it("says when nothing declares a hostname", async () => {
    render({ dns: dnsStatus({ names: [] }) });
    expect(await screen.findByText("Nothing declares a hostname to publish.")).toBeTruthy();
  });

  // spec: UI#dns-names
  it("says nothing is registered while the host is not enrolled", async () => {
    render({ registration: notEnrolled, dns: dnsStatus({ enabled: false }) });
    expect(
      await screen.findByText(/^Nothing is registered while this host is not enrolled in/),
    ).toBeTruthy();
    expect(screen.getByRole("link", { name: "Canopy" }).getAttribute("href")).toBe("/canopy");
  });

  // spec: UI#dns-names
  it("says requests are held while the registration cannot be read", async () => {
    render({ registration: { ...notEnrolled, state: "unreadable" } });
    expect(
      await screen.findByText("DNS requests are held while the registration cannot be read."),
    ).toBeTruthy();
  });

  // spec: UI#dns-names
  it("offers turning publishing off only in dangerous mode", async () => {
    render({ safetyMode: "write" });
    await screen.findByText("Addresses");
    expect(button("Turn off").disabled).toBe(true);
  });

  // spec: UI#dns-names
  it("confirms turning off with the first five names in hostname order and how many others", async () => {
    const { request } = render({ safetyMode: "dangerous" });
    await screen.findByText("Addresses");
    fireEvent.click(button("Turn off"));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/will be withdrawn from Canopy/)).toBeTruthy();
    const listed = within(dialog)
      .getAllByRole("listitem")
      .map((li) => li.textContent);
    expect(listed).toEqual([
      "a.example.org",
      "b.example.org",
      "c.example.org",
      "d.example.org",
      "e.example.org",
    ]);
    expect(within(dialog).getByText(/^and 2 others will no longer resolve in public DNS/)).toBeTruthy();
    fireEvent.click(button("Turn off", dialog));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/canopy/dns/set", { enabled: false }),
    );
  });

  // spec: CDNS#records
  it("names a hostname whose registration went unanswered as withdrawn", async () => {
    render({
      safetyMode: "dangerous",
      dns: dnsStatus({
        names: [name("x.example.org", { held: true, accepted: null, state: "withdrawing" })],
      }),
    });
    await screen.findByText("Addresses");
    fireEvent.click(button("Turn off"));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("x.example.org")).toBeTruthy();
  });

  // spec: UI#dns-names
  it("says no name is accepted when turning off withdraws none", async () => {
    render({
      safetyMode: "dangerous",
      dns: dnsStatus({
        names: [name("x.example.org", { held: false, accepted: null, state: "pending" })],
      }),
    });
    await screen.findByText("Addresses");
    fireEvent.click(button("Turn off"));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText("No name is accepted, so none is withdrawn.")).toBeTruthy();
  });

  // spec: UI#dns-names
  it("turns publishing on in write mode", async () => {
    const { request } = render({ safetyMode: "write", dns: dnsStatus({ enabled: false }) });
    await screen.findByText("Addresses");
    fireEvent.click(button("Turn on"));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/canopy/dns/set", { enabled: true }),
    );
  });

  // spec: UI#dns-names
  it("edits the addresses in write mode while publishing is off, filling from a suggestion", async () => {
    const { request } = render({ safetyMode: "write", dns: dnsStatus({ enabled: false }) });
    await screen.findByText("Addresses");
    fireEvent.click(button("Edit"));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByText("192.168.10.5");
    expect(button("Use public addresses", dialog)).toBeTruthy();
    const localRow = within(dialog).getByText("Local").closest("tr")!;
    fireEvent.click(within(localRow).getByRole("button", { name: "Use local addresses" }));
    expect((within(dialog).getByLabelText("Addresses") as HTMLTextAreaElement).value).toBe(
      "192.168.10.5",
    );
    fireEvent.click(button("Save", dialog));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/canopy/dns/set", { addresses: ["192.168.10.5"] }),
    );
  });

  // spec: UI#dns-names
  it("asks to confirm moving the names when saving addresses while publishing is on", async () => {
    const { request } = render({ safetyMode: "dangerous" });
    await screen.findByText("Addresses");
    fireEvent.click(button("Edit"));
    const editor = await screen.findByRole("dialog");
    fireEvent.click(button("Save", editor));
    expect(
      await screen.findByText("This host's accepted names will move to the new addresses."),
    ).toBeTruthy();
    expect(request.mock.calls.some(([m]) => m === "/canopy/dns/set")).toBe(false);
  });

  // spec: UI#dns-names
  it("retries a hostname waiting after a refusal", async () => {
    const { request } = render({ safetyMode: "write" });
    await screen.findByText("Addresses");
    fireEvent.click(button("Retry reports.example.net"));
    await waitFor(() =>
      expect(request).toHaveBeenCalledWith("/canopy/dns/retry", {
        hostname: "reports.example.net",
      }),
    );
  });

  // spec: UI#canopy
  it("says accepted names stay published when unenrolling", async () => {
    const { request } = render({ safetyMode: "dangerous", page: <Canopy /> });
    await waitFor(() => expect(request).toHaveBeenCalledWith("/canopy/dns/status", {}));
    await screen.findByText("Registration");
    fireEvent.click(button("Unenrol"));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/stay published in Canopy/)).toBeTruthy();
  });
});
