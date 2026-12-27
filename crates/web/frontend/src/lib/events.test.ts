import { describe, expect, it } from "vitest";
import spec from "../../../../../.workhorse/specs/interface/events.md?raw";
import { ALL_EVENT_KINDS, EVENT_KINDS, eventSummary, meetsFilter } from "./events";
import type { SeedlingEvent } from "./types";

const at = "2026-07-09T10:00:00Z";
const ev = (type: string, members: Partial<SeedlingEvent> = {}): SeedlingEvent => ({
  type,
  timestamp: at,
  ...members,
});

/** The event types the interface specifies, from the tables in its spec. */
function specifiedTypes(): string[] {
  const section = spec.slice(spec.indexOf("## Event types"), spec.indexOf("## Ordering"));
  return [...section.matchAll(/^\| `([A-Z]\w+)` \|/gm)].map((m) => m[1]);
}

// spec: UI#events-page
describe("event kinds", () => {
  const listed = ALL_EVENT_KINDS.flatMap((kind) => [...EVENT_KINDS[kind]]) as string[];

  it("puts every event type in exactly one kind", () => {
    const specified = specifiedTypes();
    expect(specified.length).toBeGreaterThan(50);
    const originatedByWeb = listed.filter((type) => type.startsWith("WebSession"));
    expect([...listed].sort()).toEqual([...specified, ...originatedByWeb].sort());
    expect(new Set(listed).size).toBe(listed.length);
  });
});

// spec: UI#events-page
describe("eventSummary", () => {
  it.each<[SeedlingEvent, string]>([
    [ev("FaultFiled", { kind: "container_crashed", description: "exited 137" }), "container_crashed: exited 137"],
    [ev("OperationCompleted", { action_name: "backup" }), "backup completed"],
    [ev("OperationFailed", { gate: "migrate", error: "exit 1" }), "gate migrate failed: exit 1"],
    [
      ev("GateStateChanged", { gate: "migrate", state: "running", previous_state: "unsatisfied" }),
      "gate migrate: unsatisfied → running",
    ],
    [ev("ParamsChanged", { changes: [{ name: "host" }, { name: "port" }] }), "params host, port changed"],
    [ev("AppUpdated", { generation: 3 }), "updated to gen 3"],
    [ev("AppUpdated", { generation: 3, changes: [{ name: "host" }] }), "updated to gen 3, params host changed"],
    [
      ev("ResourceStateChanged", { resource_type: "job", resource_name: null, instance_id: "a1", state: "running" }),
      "job/a1 → running",
    ],
    [
      ev("InstanceHealthChanged", { resource_type: "deployment", resource_name: "web", health: null }),
      "deployment/web → no health",
    ],
    [
      ev("ExternalVolumeMapped", {
        external_name: "data",
        target: { kind: "app", app: "shop", volume: "files" },
        read_only: true,
      }),
      "data → shop/files (read-only)",
    ],
    [
      ev("ExternalServiceMapped", { external_name: "db", target: { kind: "app", app: "shop", service: "pg" } }),
      "db → shop/pg",
    ],
    [ev("SiteVolumeSnapshotted", { name: "snap", source: { kind: "site", name: "files" } }), "snap from files"],
    [
      ev("SiteIngressAttachmentAdded", {
        name: "intranet",
        port: 443,
        protocol: "http",
        target_kind: "redirect",
        redirect_url: "https://example.com",
      }),
      "intranet:443/http → https://example.com added",
    ],
    [ev("PostgresClusterUpdated", { cluster: "main", changes: { memory: 1, cpus: 2 } }), "cluster main: memory, cpus changed"],
    [ev("PostgresCatalogChanged", { kind: "base", major: 18 }), "Postgres 18 base removed"],
    [ev("BackupEnded", { backup_type: "postgres", instance: "main", outcome: "failure" }), "postgres main: failure"],
    [ev("EventsDropped", { skipped: 7 }), "7 events missed"],
    [
      ev("MeshServiceExposed", {
        name: "sync",
        port: 80,
        protocol: "tcp",
        target: { kind: "app", app: "tamanu", service: "web" },
        target_port: 8080,
        access: "nodes",
        nodes: ["a", "b"],
      }),
      "sync 80/tcp → tamanu/web:8080, for 2 nodes",
    ],
    [ev("MeshServiceUnexposed", { name: "sync" }), "sync"],
    [ev("EventsDropped"), "events missed"],
  ])("summarises %o", (event, summary) => {
    expect(eventSummary(event)).toBe(summary);
  });

  it("leaves the details of an unknown type empty", () => {
    expect(eventSummary(ev("SomethingNew"))).toBe("");
  });
});

// spec: EVT#event-history
describe("meetsFilter", () => {
  const event = ev("ParamsChanged", {
    app: "shop",
    actor: { kind: "oi_key", id: "abc", display: "Rig" },
    changes: [{ name: "host", new_value: "Shop.Example" }],
  });

  it("meets every condition given", () => {
    expect(meetsFilter(event, {})).toBe(true);
    expect(
      meetsFilter(event, {
        types: ["ParamsChanged"],
        app: "shop",
        actor: { kind: "oi_key", id: "abc" },
        text: "shop.EXAMPLE",
      }),
    ).toBe(true);
    expect(meetsFilter(event, { types: ["AppUpdated"] })).toBe(false);
    expect(meetsFilter(event, { app: "blog" })).toBe(false);
    expect(meetsFilter(event, { actor: { kind: "other", id: "abc" } })).toBe(false);
    expect(meetsFilter(event, { text: "nowhere" })).toBe(false);
  });

  it("matches text in values and not in members' names", () => {
    expect(meetsFilter(event, { text: "new_value" })).toBe(false);
  });

  it("shows a gap whatever the filter, since what it stands for could have met it", () => {
    expect(meetsFilter(ev("EventsDropped"), { types: [], app: "x", text: "y" })).toBe(true);
  });
});
