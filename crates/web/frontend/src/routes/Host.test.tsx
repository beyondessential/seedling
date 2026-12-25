import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import type { HostStatus, MetricsQueryParams } from "../lib/types";
import { renderWithSession } from "../test/harness";
import { plots } from "../test/uplotMock";
import Host, { formatBytes, formatUptime } from "./Host";

const status = (secret_key: string) => ({
  hostname: "host-01",
  version: "0.12.0",
  uptime_secs: 3 * 86400 + 4 * 3600,
  spki_fingerprint: "SHA256:abc",
  secret_key,
});

const CHECKED_AT = "2026-11-28T02:33:02Z";

const host: HostStatus = {
  checked_at: CHECKED_AT,
  facts: {
    hostname: "host-01",
    osName: "Debian GNU/Linux",
    osVersion: "13",
    kernel: "6.12.57+deb13-amd64",
    arch: "x86_64",
    cpuCores: 8,
    totalMemoryBytes: 32 * 1024 ** 3,
    ipv4: true,
    ipv6: false,
    filesystems: [
      { mountpoint: "/", fsType: "ext4" },
      { mountpoint: "/var/lib/seedling", fsType: "btrfs" },
    ],
    lanIps: ["192.168.20.14"],
    wanIpv4: "203.0.113.27",
    munin: false,
  },
  checks: [
    {
      check: "disk_free",
      instances: {
        "/var/lib/seedling": {
          result: "warning",
          detail: { percent_used: 83, free_bytes: 81.4 * 1024 ** 3, reason: "at or above 80% used" },
        },
        "/": { result: "passed", detail: { percent_used: 42, free_bytes: 61.2 * 1024 ** 3 } },
      },
    },
    { check: "memory", result: "passed", detail: { summary: "61% used, 19.2 of 31.3 GiB" } },
    {
      check: "tailscale_config",
      result: "skipped",
      detail: { summary: "no Tailscale daemon", reason: "not installed" },
    },
  ],
};

const fixtures = (secret_key = "sealed", hostStatus: unknown = host) => ({
  "/server/status": status(secret_key),
  "/server/host": hostStatus,
});

const rowOf = (text: string) =>
  screen
    .getAllByText(text)
    .map((el) => el.closest("tr"))
    .find((row) => row !== null)!;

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

describe("Host checks and facts", () => {
  // spec: UI#operator-capabilities
  it("shows when the checks last ran", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    expect(
      await screen.findByText(`Checked ${new Date(CHECKED_AT).toLocaleString()}`),
    ).toBeTruthy();
  });

  // spec: UI#operator-capabilities
  it("shows each check's result and summary", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    const memory = (await screen.findByText("memory")).closest("tr")!;
    expect(within(memory).getByText("passed")).toBeTruthy();
    expect(within(memory).getByText("61% used, 19.2 of 31.3 GiB")).toBeTruthy();
    const tailscale = rowOf("tailscale_config");
    expect(within(tailscale).getByText("skipped")).toBeTruthy();
    expect(within(tailscale).getByText("no Tailscale daemon")).toBeTruthy();
  });

  // spec: UI#operator-capabilities
  it("shows each instance's key and result under its check, graded by the worst", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    const check = (await screen.findByText("disk_free")).closest("tr")!;
    expect(within(check).getByText("warning")).toBeTruthy();
    expect(within(check).getByText("2 filesystems")).toBeTruthy();

    const root = rowOf("/");
    expect(within(root).getByText("passed")).toBeTruthy();
    expect(within(root).getByText("42% used, 61.2 GiB free")).toBeTruthy();
    const data = rowOf("/var/lib/seedling");
    expect(within(data).getByText("warning")).toBeTruthy();
    expect(within(data).getByText("83% used, 81.4 GiB free")).toBeTruthy();

    const rows = screen.getAllByRole("row").map((row) => row.textContent);
    const first = rows.findIndex((text) => text?.startsWith("disk_free"));
    expect(rows[first + 1]?.startsWith("/passed")).toBe(true);
    expect(rows[first + 2]?.startsWith("/var/lib/seedling")).toBe(true);
  });

  // spec: UI#operator-capabilities
  it("shows the host facts", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    const os = (await screen.findByText("Operating system")).closest("tr")!;
    expect(within(os).getByText("Debian GNU/Linux 13")).toBeTruthy();
    expect(within(rowOf("Kernel")).getByText("6.12.57+deb13-amd64")).toBeTruthy();
    expect(within(rowOf("Processors")).getByText("8")).toBeTruthy();
    expect(within(rowOf("Memory")).getByText("32.0 GiB")).toBeTruthy();
    expect(within(rowOf("IPv4 egress")).getByText("yes")).toBeTruthy();
    expect(within(rowOf("IPv6 egress")).getByText("no")).toBeTruthy();
    expect(within(rowOf("Filesystems")).getByText("/var/lib/seedling btrfs")).toBeTruthy();
    expect(within(rowOf("LAN addresses")).getByText("192.168.20.14")).toBeTruthy();
    expect(within(rowOf("Public address")).getByText("203.0.113.27")).toBeTruthy();
    expect(within(rowOf("Munin")).getByText("not installed")).toBeTruthy();
  });

  // spec: UI#operator-capabilities
  it("shows an undetermined fact as missing, not as no or zero", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    await screen.findByText("Operating system");
    for (const label of ["Network NAT64", "Time zone", "Host up", "Virtualisation"]) {
      expect(within(rowOf(label)).getByText("—")).toBeTruthy();
    }
    expect(within(rowOf("Network NAT64")).queryByText("no")).toBeNull();
  });

  // spec: UI#operator-capabilities
  it("says the checks have not run yet before they first do", async () => {
    renderWithSession(<Host />, {
      fixtures: fixtures("sealed", { checked_at: null, facts: {}, checks: [] }),
    });
    expect(await screen.findByText("Not checked yet")).toBeTruthy();
    expect(screen.getByText("No checks have run yet.")).toBeTruthy();
    expect(screen.getByText("No facts determined yet.")).toBeTruthy();
    expect(screen.queryByText("Operating system")).toBeNull();
  });

  it("shows an error for the checks without hiding the host's status", async () => {
    renderWithSession(<Host />, {
      fixtures: fixtures("sealed", {
        ok: false,
        error: { code: "internal", message: "checks exploded" },
      }),
    });
    expect(await screen.findByText(/checks exploded/)).toBeTruthy();
    expect(screen.getByText("host-01")).toBeTruthy();
    expect(screen.queryByText("No checks have run yet.")).toBeNull();
  });

  it("formats sizes in binary units", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KiB");
    expect(formatBytes(31.3 * 1024 ** 3)).toBe("31.3 GiB");
  });
});

const series = (labels: Record<string, string>, avg = 1) => ({
  labels,
  points: [{ at: "2026-12-03T00:00:00Z", min: avg, max: avg, avg }],
});

const metrics = (
  answers: Record<string, ReturnType<typeof series>[] | { ok: false; error: unknown }>,
) => ({
  "/metrics/query": (p: MetricsQueryParams) => {
    const answer = answers[p.metric] ?? [];
    if (!Array.isArray(answer)) return answer;
    return { metric: p.metric, kind: "gauge", step: 60, series: answer };
  },
});

describe("Host sections", () => {
  // spec: UI#operator-capabilities
  it("expands every section when it loads", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    await screen.findByText("Operating system");
    for (const name of ["Checks", "Metrics", "Facts"]) {
      expect(screen.getByRole("button", { name }).getAttribute("aria-expanded")).toBe("true");
    }
  });

  // spec: UI#operator-capabilities
  it("puts Metrics between Checks and Facts", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    await screen.findByText("Operating system");
    const order = screen
      .getAllByRole("button", { expanded: true })
      .map((b) => b.textContent)
      .filter((t) => ["Checks", "Metrics", "Facts"].includes(t ?? ""));
    expect(order).toEqual(["Checks", "Metrics", "Facts"]);
  });

  // spec: UI#operator-capabilities
  it("collapses a section under its heading", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    const os = await screen.findByText("Operating system");
    fireEvent.click(screen.getByRole("button", { name: "Facts" }));
    expect(os.closest("[hidden]")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Facts" }));
    expect(os.closest("[hidden]")).toBeNull();
  });

  // spec: UI#metric-graphs
  it("hides the range buttons with the Metrics section", async () => {
    renderWithSession(<Host />, { fixtures: fixtures() });
    expect(await screen.findByRole("button", { name: "450d" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Metrics" }));
    expect(screen.queryByRole("button", { name: "450d" })).toBeNull();
  });
});

// spec: UI#operator-capabilities
describe("Host metrics", () => {
  beforeEach(() => {
    plots.length = 0;
  });

  it("groups the graphs as Host, Seedling and a site ingress per hostname", async () => {
    renderWithSession(<Host />, {
      fixtures: {
        ...fixtures(),
        ...metrics({
          host_disk_read_bytes_total: [series({ device: "nvme0n1" })],
          host_network_received_bytes_total: [series({ interface: "eth0" })],
          ingress_requests_total: [
            series({ app: "", hostname: "intranet.site.internal", class: "2xx" }),
            series({ app: "wiki", hostname: "wiki.example.internal", class: "2xx" }),
          ],
        }),
      },
    });
    expect(await screen.findByText("Site ingress")).toBeTruthy();
    expect(screen.getByText("Host", { selector: "p" })).toBeTruthy();
    expect(screen.getByText("Seedling", { selector: "p" })).toBeTruthy();
    expect(screen.getByText("intranet.site.internal")).toBeTruthy();
    expect(screen.queryByText("wiki.example.internal")).toBeNull();
    expect(screen.getAllByText("nvme0n1").length).toBe(3);
    expect(screen.getByText("eth0")).toBeTruthy();
    for (const title of ["Processor", "Memory", "Swap", "Load", "Filesystem free", "Reconciliation"]) {
      expect(screen.getByText(title, { selector: "p" })).toBeTruthy();
    }
  });

  it("queries a site ingress's hostname without an app", async () => {
    const { request } = renderWithSession(<Host />, {
      fixtures: {
        ...fixtures(),
        ...metrics({
          ingress_requests_total: [series({ app: "", hostname: "intranet.site.internal", class: "2xx" })],
        }),
      },
    });
    await waitFor(() => {
      const queries = request.mock.calls
        .filter((c) => c[0] === "/metrics/query")
        .map((c) => c[1] as MetricsQueryParams);
      expect(
        queries.some(
          (q) =>
            q.metric === "ingress_latency_seconds" &&
            q.labels?.hostname === "intranet.site.internal" &&
            q.labels.app === undefined,
        ),
      ).toBe(true);
    });
  });

  it("draws the graphs that have samples", async () => {
    renderWithSession(<Host />, {
      fixtures: {
        ...fixtures(),
        ...metrics({ host_load: [series({ period: "1m" }, 2), series({ period: "5m" }, 3)] }),
      },
    });
    await waitFor(() => expect(plots).toHaveLength(1));
    expect(plots[0].options.series).toHaveLength(7);
  });

  it("shows the error of a failed query among the graphs", async () => {
    renderWithSession(<Host />, {
      fixtures: {
        ...fixtures(),
        ...metrics({
          host_swap_used_bytes: { ok: false, error: { code: "internal", message: "swap unreadable" } },
        }),
      },
    });
    expect(await screen.findByText(/swap unreadable/)).toBeTruthy();
  });
});
