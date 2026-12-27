import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { renderWithSession } from "../test/harness";
import type {
  TlsCertificate,
  TlsDnsProvider,
  TlsHostnameView,
  TlsPolicy,
} from "../lib/types";
import Certificates from "./Certificates";

const now = Math.floor(Date.now() / 1000);

const provider: TlsDnsProvider = {
  name: "r53-main",
  kind: "route53",
  created_at: now - 86400,
  updated_at: now - 3600,
  zones: ["example.com", "example.net"],
};

const policy: TlsPolicy = {
  hostname: "*.example.com",
  strategy: "acme",
  dns_provider: "r53-main",
  updated_at: now - 3600,
};

const manualCert: TlsCertificate = {
  id: 3,
  hostname: "shop.example.com",
  san_dns_names: ["shop.example.com"],
  requested_hostnames: null,
  requested_not_covered: null,
  renews: null,
  pending_renewal: null,
  state: "active",
  origin: "manual",
  key_type: "ecdsa_p256",
  issuer: "CN=Example CA",
  not_before: now - 86400,
  not_after: now + 30 * 86400,
  serial: "ab12cd34",
  self_signed: true,
  note: null,
  acme_account_id: null,
  created_at: now - 86400,
  updated_at: now - 86400,
};

const pendingCsr: TlsCertificate = {
  id: 5,
  hostname: "csr.example.com",
  san_dns_names: null,
  requested_hostnames: ["csr.example.com"],
  requested_not_covered: null,
  renews: null,
  pending_renewal: null,
  state: "csr_pending",
  origin: "csr",
  key_type: "ecdsa_p256",
  issuer: null,
  not_before: null,
  not_after: null,
  serial: null,
  self_signed: false,
  note: null,
  acme_account_id: null,
  created_at: now - 600,
  updated_at: now - 600,
};

// ACME-DNS-issued certs must not appear in the manual/CSR section.
const acmeCert: TlsCertificate = {
  id: 8,
  hostname: "auto.example.com",
  san_dns_names: ["auto.example.com"],
  requested_hostnames: null,
  requested_not_covered: null,
  renews: null,
  pending_renewal: null,
  state: "active",
  origin: "acme_dns",
  key_type: "ecdsa_p256",
  issuer: "CN=Fake LE",
  not_before: now - 86400,
  not_after: now + 60 * 86400,
  serial: "ef56",
  self_signed: false,
  note: null,
  acme_account_id: 1,
  created_at: now - 86400,
  updated_at: now - 86400,
};

const CERT_PEM = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
const KEY_PEM = "-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----\n";
const CSR_PEM =
  "-----BEGIN CERTIFICATE REQUEST-----\nMIIC\n-----END CERTIFICATE REQUEST-----\n";

function baseFixtures(overrides: Record<string, unknown> = {}) {
  return {
    "/tls/hostnames/list": { hostnames: [] },
    "/tls/policies/list": { policies: [policy] },
    "/tls/dns-providers/list": { providers: [provider] },
    "/tls/certificates/list": { certificates: [manualCert, pendingCsr, acmeCert] },
    ...overrides,
  };
}

/** The only role=button element in a policy/provider/stored-cert row (other
 *  than any named text buttons) is its unlabelled row-action icon button. */
function rowFor(text: string): HTMLElement {
  const row = screen.getByText(text).closest("tr");
  expect(row).not.toBeNull();
  return row as HTMLElement;
}

/** getByDisplayValue normalises whitespace, which mangles multi-line PEM
 *  bodies — read the textarea values directly instead. */
function textareaValues(): string[] {
  return Array.from(document.querySelectorAll("textarea")).map((t) => t.value);
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("Certificates", () => {
  // spec: UI#certificates
  it("renders policies and stored certificates", async () => {
    renderWithSession(<Certificates />, { fixtures: baseFixtures() });

    expect(await screen.findByText("*.example.com")).toBeTruthy();
    expect(within(rowFor("*.example.com")).getByText("r53-main")).toBeTruthy();
    expect(within(rowFor("*.example.com")).getByText("ACME DNS-01")).toBeTruthy();

    // Stored certificates: manual cert with state/origin/self-signed flags,
    // plus the serial from the certificate.
    const certRow = rowFor("shop.example.com");
    expect(within(certRow).getByText("manual")).toBeTruthy();
    expect(within(certRow).getByText("active")).toBeTruthy();
    expect(within(certRow).getByText("self-signed")).toBeTruthy();
    expect(within(certRow).getByText("CN=Example CA")).toBeTruthy();
    expect(within(certRow).getByText("ab12cd34")).toBeTruthy();

    // Pending CSR row exposes the CSR actions instead of delete.
    const csrRow = rowFor("csr.example.com");
    expect(within(csrRow).getByRole("button", { name: "Show CSR" })).toBeTruthy();
    expect(within(csrRow).getByRole("button", { name: "Upload cert" })).toBeTruthy();

    // ACME-DNS-issued certs are excluded from the manual section.
    expect(screen.queryByText("auto.example.com")).toBeNull();
  });

  // spec: UI#certificates
  it("flags certificates near or past expiry and groups by hostname", async () => {
    const expiring: TlsCertificate = {
      ...manualCert,
      id: 10,
      hostname: "soon.example.com",
      not_after: now + 5 * 86400,
      serial: "0e15",
      self_signed: false,
    };
    const expired: TlsCertificate = {
      ...manualCert,
      id: 11,
      hostname: "soon.example.com",
      not_after: now - 86400,
      serial: "0e14",
      self_signed: false,
    };
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/list": { certificates: [manualCert, expiring, expired] },
      }),
    });
    await screen.findAllByText("soon.example.com");
    const soonRow = rowFor("0e15");
    expect(within(soonRow).getByText("expires soon")).toBeTruthy();
    // Rows for the same hostname are adjacent (grouped), newest expiry first.
    const expiredRow = rowFor("0e14");
    expect(within(expiredRow).getByText("expired")).toBeTruthy();
    expect(soonRow.nextElementSibling).toBe(expiredRow);
    // The healthy cert shows no expiry flag.
    const healthy = rowFor("shop.example.com");
    expect(within(healthy).queryByText(/expire/)).toBeNull();
  });

  // spec: UI#certificates
  it("shows what a CSR asked for when the CA signed something else", async () => {
    const rewritten: TlsCertificate = {
      ...manualCert,
      id: 12,
      hostname: "example.com",
      requested_hostnames: ["www.example.com"],
      requested_not_covered: ["www.example.com"],
      origin: "csr",
      serial: "0e16",
      self_signed: false,
    };
    const asRequested: TlsCertificate = {
      ...manualCert,
      id: 13,
      hostname: "api.example.com",
      requested_hostnames: ["api.example.com"],
      requested_not_covered: [],
      origin: "csr",
      serial: "0e17",
      self_signed: false,
    };
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/list": { certificates: [rewritten, asRequested] },
      }),
    });

    await screen.findByText("requested www.example.com");
    const rewrittenRow = rowFor("0e16");
    expect(within(rewrittenRow).getByText("requested www.example.com")).toBeTruthy();
    expect(within(rewrittenRow).getByText("not covered: www.example.com")).toBeTruthy();

    // A request the certificate does meet says nothing extra: the requested
    // name would only repeat the primary SAN.
    const metRow = rowFor("0e17");
    expect(within(metRow).queryByText(/^requested /)).toBeNull();
    expect(within(metRow).queryByText(/^not covered/)).toBeNull();
  });

  // spec: UI#certificates
  it("names every requested hostname and each one the CA missed", async () => {
    const partial: TlsCertificate = {
      ...manualCert,
      id: 14,
      hostname: "www.example.com",
      requested_hostnames: ["www.example.com", "api.example.com", "example.com"],
      requested_not_covered: ["api.example.com"],
      origin: "csr",
      serial: "0e18",
      self_signed: false,
    };
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/list": { certificates: [partial] },
      }),
    });

    const row = await waitFor(() => rowFor("0e18"));
    expect(
      within(row).getByText("requested www.example.com, api.example.com, example.com"),
    ).toBeTruthy();
    expect(within(row).getByText("not covered: api.example.com")).toBeTruthy();
  });

  it("renders the empty states", async () => {
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/policies/list": { policies: [] },
        "/tls/dns-providers/list": { providers: [] },
        "/tls/certificates/list": { certificates: [] },
      }),
    });

    expect(
      await screen.findByText("No policies."),
    ).toBeTruthy();
    expect(
      screen.getByText("No manual or CSR-derived certificates stored."),
    ).toBeTruthy();
  });

  it("shows an error alert per failing section query", async () => {
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/policies/list": {
          ok: false,
          error: { code: "internal", message: "policies broke" },
        },
        "/tls/certificates/list": {
          ok: false,
          error: { code: "internal", message: "certs broke" },
        },
      }),
    });

    expect(await screen.findByText(/policies broke/)).toBeTruthy();
    expect(await screen.findByText(/certs broke/)).toBeTruthy();
  });

  it("shows that the DNS providers to bind to cannot be read", async () => {
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/dns-providers/list": {
          ok: false,
          error: { code: "internal", message: "providers broke" },
        },
      }),
    });
    expect(await screen.findByText(/providers broke/)).toBeTruthy();
  });

  it("disables mutating buttons in read mode", async () => {
    renderWithSession(<Certificates />, { fixtures: baseFixtures() });

    await screen.findByText("*.example.com");
    for (const name of ["Bind domain", "Generate CSR", "Upload manual cert"]) {
      const btn = screen.getByRole("button", { name }) as HTMLButtonElement;
      expect(btn.disabled).toBe(true);
    }
  });

  /** Opens the bind dialog, types a domain and chooses a strategy. */
  async function openBind(domain: string, strategy?: string) {
    fireEvent.click(await screen.findByRole("button", { name: "Bind domain" }));
    fireEvent.change(await screen.findByLabelText("Domain or wildcard"), {
      target: { value: domain },
    });
    if (strategy) {
      fireEvent.mouseDown(screen.getByLabelText("Strategy"));
      fireEvent.click(await screen.findByRole("option", { name: strategy }));
    }
  }

  // spec: UI#certificates
  it("says how deep a wildcard reaches and which match wins", async () => {
    renderWithSession(<Certificates />, { fixtures: baseFixtures(), safetyMode: "write" });
    await screen.findByText("*.example.com");
    fireEvent.click(screen.getByRole("button", { name: "Bind domain" }));
    await screen.findByLabelText("Domain or wildcard");
    expect(
      screen.getByText("A wildcard covers subdomains at any depth; the most specific match wins."),
    ).toBeTruthy();
  });

  // spec: UI#certificates
  it.each([
    ["Canopy", "canopy", "No fallback to another strategy"],
    ["ACME HTTP-01", "http01", "No fallback to another strategy"],
    ["Internal CA", "internal", "Clients must trust this host's CA"],
  ])("binds a domain to %s with no DNS provider", async (label, strategy, help) => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({ "/tls/policies/set": {} }),
      safetyMode: "write",
    });
    await screen.findByText("*.example.com");
    await openBind(" new.example.com ", label);
    expect(screen.getByText(help)).toBeTruthy();
    expect(screen.queryByLabelText("DNS provider")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/policies/set", {
        hostname: "new.example.com",
        strategy,
      });
    });
    await waitFor(() => expect(screen.queryByText("Bind domain", { selector: "h2" })).toBeNull());
  });

  // spec: UI#certificates
  it("binds a domain to ACME DNS-01 with any DNS provider", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures(),
      safetyMode: "write",
    });
    await screen.findByText("*.example.com");
    await openBind("api.example.com", "ACME DNS-01");
    expect(screen.getByText("Any that covers the domain")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/policies/set", {
        hostname: "api.example.com",
        strategy: "acme",
      });
    });
  });

  // spec: UI#certificates
  it("binds a domain to ACME DNS-01 with a chosen DNS provider", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/dns-providers/list": {
          providers: [provider, { ...provider, name: "lab-account", zones: null }],
        },
      }),
      safetyMode: "write",
    });
    await screen.findByText("*.example.com");
    await openBind("api.example.com", "ACME DNS-01");
    fireEvent.mouseDown(screen.getByLabelText("DNS provider"));
    const chosen = await screen.findByRole("option", { name: /r53-main \(route53\)/ });
    expect(within(chosen).getByText("example.com, example.net")).toBeTruthy();
    expect(
      within(screen.getByRole("option", { name: /lab-account/ })).getByText("zones not read"),
    ).toBeTruthy();
    fireEvent.click(chosen);
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/policies/set", {
        hostname: "api.example.com",
        strategy: "acme",
        dns_provider: "r53-main",
      });
    });
  });

  // spec: UI#certificates
  it("keeps the bind dialog open with the reason when a policy is refused", async () => {
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/policies/set": {
          ok: false,
          error: {
            code: "requirements_invalid",
            message: 'site ingress "shop-alias" pins shop.example.net to acme',
          },
        },
      }),
      safetyMode: "write",
    });
    await screen.findByText("*.example.com");
    await openBind("shop.example.net", "Canopy");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const dialog = screen.getByRole("dialog");
    expect(await within(dialog).findByText(/site ingress "shop-alias" pins/)).toBeTruthy();
  });

  // spec: UI#certificates
  it("lists each policy's strategy, with its DNS provider for ACME DNS-01 alone", async () => {
    const policies: TlsPolicy[] = [
      { hostname: "later.example.com", strategy: "canopy", updated_at: now - 60 },
      { hostname: "lab.example.com", strategy: "acme", updated_at: now - 60 },
      { hostname: "lan.example.com", strategy: "internal", updated_at: now - 60 },
    ];
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({ "/tls/policies/list": { policies } }),
    });
    await screen.findByText("later.example.com");
    expect(within(rowFor("later.example.com")).getByText("Canopy")).toBeTruthy();
    expect(within(rowFor("later.example.com")).getByText("—")).toBeTruthy();
    expect(within(rowFor("lab.example.com")).getByText("ACME DNS-01")).toBeTruthy();
    expect(within(rowFor("lab.example.com")).getByText("any")).toBeTruthy();
    expect(within(rowFor("lan.example.com")).getByText("Internal CA")).toBeTruthy();
  });

  // spec: UI#certificates
  // spec: UI#guarded-controls
  it("clears a policy after confirmation", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures(),
      safetyMode: "dangerous",
    });

    await screen.findByText("*.example.com");
    fireEvent.click(within(rowFor("*.example.com")).getByRole("button"));

    expect(await screen.findByText("Clear policy")).toBeTruthy();
    expect(screen.getByText(/Clear the policy for "\*\.example\.com"/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/policies/clear", {
        hostname: "*.example.com",
      });
    });
  });

  it("deletes a stored certificate after confirmation in dangerous mode", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures(),
      safetyMode: "dangerous",
    });

    await screen.findByText("shop.example.com");
    fireEvent.click(within(rowFor("shop.example.com")).getByRole("button"));

    expect(await screen.findByText("Delete certificate")).toBeTruthy();
    expect(
      screen.getByText(/Delete cert #3 \(shop\.example\.com\)\?/),
    ).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/delete", { id: 3 });
    });
  });

  it("uploads a manual certificate and closes on a clean result", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/upload-manual": {
          primary_san: "shop.example.com",
          san_dns_names: ["shop.example.com"],
          warnings: [],
        },
      }),
      safetyMode: "write",
    });

    fireEvent.click(await screen.findByRole("button", { name: "Upload manual cert" }));
    fireEvent.change(
      await screen.findByPlaceholderText("-----BEGIN CERTIFICATE-----..."),
      { target: { value: CERT_PEM } },
    );
    fireEvent.change(screen.getByPlaceholderText("-----BEGIN PRIVATE KEY-----..."), {
      target: { value: KEY_PEM },
    });
    fireEvent.click(screen.getByRole("button", { name: "Upload" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/upload-manual", {
        cert_pem: CERT_PEM,
        key_pem: KEY_PEM,
      });
    });
    await waitFor(() => {
      expect(screen.queryByText("Upload manual certificate")).toBeNull();
    });
  });

  it("keeps the manual upload dialog open to show warnings", async () => {
    renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/upload-manual": {
          primary_san: "shop.example.com",
          san_dns_names: ["shop.example.com", "www.example.com"],
          warnings: ["certificate expires in 3 days"],
        },
      }),
      safetyMode: "write",
    });

    fireEvent.click(await screen.findByRole("button", { name: "Upload manual cert" }));
    fireEvent.change(
      await screen.findByPlaceholderText("-----BEGIN CERTIFICATE-----..."),
      { target: { value: CERT_PEM } },
    );
    fireEvent.change(screen.getByPlaceholderText("-----BEGIN PRIVATE KEY-----..."), {
      target: { value: KEY_PEM },
    });
    fireEvent.click(screen.getByRole("button", { name: "Upload" }));

    expect(
      await screen.findByText(/Uploaded with warnings: certificate expires in 3 days/),
    ).toBeTruthy();
    expect(
      screen.getByText(/Will cover: shop\.example\.com, www\.example\.com/),
    ).toBeTruthy();
    expect(screen.getByRole("button", { name: "OK" })).toBeTruthy();
  });

  it("generates a CSR, shows the PEM, and supports copy and download", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const createObjectURL = vi.fn(() => "blob:test");
    const revokeObjectURL = vi.fn();
    Object.assign(URL, { createObjectURL, revokeObjectURL });
    const anchorClick = vi
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(() => undefined);

    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/csr/begin": { id: 9, csr_pem: CSR_PEM },
      }),
      safetyMode: "write",
    });

    fireEvent.click(await screen.findByRole("button", { name: "Generate CSR" }));
    fireEvent.change(await screen.findByLabelText("Hostnames"), {
      target: { value: "csr2.example.com, www.csr2.example.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Generate" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/csr/begin", {
        hostnames: ["csr2.example.com", "www.csr2.example.com"],
      });
    });
    expect(await screen.findByText("Pending CSR #9")).toBeTruthy();
    expect(textareaValues()).toContain(CSR_PEM);

    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(CSR_PEM));

    fireEvent.click(screen.getByRole("button", { name: "Download" }));
    expect(createObjectURL).toHaveBeenCalled();
    expect(anchorClick).toHaveBeenCalled();
    expect(revokeObjectURL).toHaveBeenCalledWith("blob:test");
  });

  // spec: UI#certificates
  it("sends a wildcard CSR request through to the runtime", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/csr/begin": { id: 10, csr_pem: CSR_PEM },
      }),
      safetyMode: "write",
    });

    fireEvent.click(await screen.findByRole("button", { name: "Generate CSR" }));
    fireEvent.change(await screen.findByLabelText("Hostnames"), {
      target: { value: "*.example.com example.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Generate" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/csr/begin", {
        hostnames: ["*.example.com", "example.com"],
      });
    });
  });

  // spec: UI#certificates
  it("offers to renew an expiring certificate from what its CA issued", async () => {
    // Requested one name, issued as a wildcard plus the apex.
    const widened: TlsCertificate = {
      ...manualCert,
      id: 20,
      hostname: "*.doma.in",
      san_dns_names: ["*.doma.in", "doma.in"],
      requested_hostnames: ["a.doma.in"],
      requested_not_covered: [],
      origin: "csr",
      not_after: now + 5 * 86400,
      serial: "0e20",
      self_signed: false,
    };
    const servedBy = (hostname: string, id: number): TlsHostnameView => ({
      hostname,
      apps: ["web"],
      site_ingresses: [],
      pin: null,
      status: "active",
      chain: null,
      active_cert: {
        id,
        origin: "csr",
        issuer: null,
        not_before: now - 86400,
        not_after: now + 5 * 86400,
        self_signed: false,
        ari_window_start: null,
        ari_window_end: null,
      },
      last_issuance: null,
      last_error: null,
      retry_block: null,
      force_retry_at: null,
      next_issuance_at: null,
      next_issuance_source: null,
    });
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/list": { certificates: [manualCert, widened] },
        "/tls/hostnames/list": {
          hostnames: [
            servedBy("a.doma.in", 20),
            servedBy("b.doma.in", 20),
            servedBy("shop.example.com", 3),
          ],
        },
        "/tls/certificates/csr/begin": { id: 21, csr_pem: CSR_PEM },
      }),
      safetyMode: "write",
    });

    const row = await waitFor(() => rowFor("0e20"));
    // A certificate outside the expiry window is not offered a renewal.
    expect(
      within(rowFor("ab12cd34")).queryByRole("button", { name: "Renew" }),
    ).toBeNull();

    fireEvent.click(within(row).getByRole("button", { name: "Renew" }));
    expect(await screen.findByText("Renew certificate #20")).toBeTruthy();
    // Pre-filled, editably, with the SANs and the hostnames it serves.
    await waitFor(() =>
      expect((screen.getByLabelText("Hostnames") as HTMLTextAreaElement).value).toBe(
        "*.doma.in, doma.in, a.doma.in, b.doma.in",
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Generate" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/csr/begin", {
        hostnames: ["*.doma.in", "doma.in", "a.doma.in", "b.doma.in"],
        renews: 20,
      });
    });
  });

  // spec: UI#certificates
  it("leads to a pending renewal rather than offering another", async () => {
    const expiring: TlsCertificate = {
      ...manualCert,
      id: 22,
      hostname: "old.example.com",
      not_after: now + 5 * 86400,
      serial: "0e22",
      self_signed: false,
      pending_renewal: 23,
    };
    const renewal: TlsCertificate = {
      ...pendingCsr,
      id: 23,
      hostname: "old.example.com",
      requested_hostnames: ["old.example.com"],
      renews: 22,
    };
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/list": { certificates: [expiring, renewal] },
        "/tls/certificates/csr/get": { id: 23, csr_pem: CSR_PEM },
      }),
      safetyMode: "write",
    });

    const row = await waitFor(() => rowFor("0e22"));
    expect(within(row).queryByRole("button", { name: "Renew" })).toBeNull();
    expect(screen.getByText("renews #22")).toBeTruthy();

    fireEvent.click(within(row).getByRole("button", { name: "Renewal #23" }));
    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/csr/get", { id: 23 });
    });
    expect(await screen.findByText("Pending CSR #23")).toBeTruthy();
  });

  it("re-shows the CSR PEM for a pending certificate", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/csr/get": { id: 5, csr_pem: CSR_PEM },
      }),
    });

    await screen.findByText("csr.example.com");
    fireEvent.click(screen.getByRole("button", { name: "Show CSR" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/csr/get", { id: 5 });
    });
    expect(await screen.findByText("Pending CSR #5")).toBeTruthy();
    expect(textareaValues()).toContain(CSR_PEM);
  });

  it("uploads the signed certificate for a pending CSR", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures({
        "/tls/certificates/csr/upload-cert": { warnings: [] },
      }),
      safetyMode: "write",
    });

    await screen.findByText("csr.example.com");
    fireEvent.click(screen.getByRole("button", { name: "Upload cert" }));

    expect(
      await screen.findByText("Upload signed cert for csr.example.com (#5)"),
    ).toBeTruthy();
    fireEvent.change(screen.getByPlaceholderText("-----BEGIN CERTIFICATE-----..."), {
      target: { value: CERT_PEM },
    });
    fireEvent.click(screen.getByRole("button", { name: "Upload" }));

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/csr/upload-cert", {
        id: 5,
        cert_pem: CERT_PEM,
      });
    });
  });

  // spec: UI#guarded-controls
  it("cancels a pending CSR from the row action", async () => {
    const { request } = renderWithSession(<Certificates />, {
      fixtures: baseFixtures(),
      safetyMode: "dangerous",
    });

    await screen.findByText("csr.example.com");
    // The pending row's buttons are Show CSR, Upload cert, then the
    // unlabelled cancel icon button.
    const buttons = within(rowFor("csr.example.com")).getAllByRole("button");
    expect(buttons).toHaveLength(3);
    fireEvent.click(buttons[2]);

    await waitFor(() => {
      expect(request).toHaveBeenCalledWith("/tls/certificates/csr/cancel", { id: 5 });
    });
  });
});
