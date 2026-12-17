import { describe, expect, it } from "vitest";
import {
  awaitingRestart,
  behind,
  clusterDatabases,
  isPostgresEvent,
  unmappedDatabases,
  unsettledSignature,
  versionText,
} from "./postgres";
import { cluster, database } from "../test/postgresFixtures";

describe("isPostgresEvent", () => {
  it("matches the Postgres events only", () => {
    expect(isPostgresEvent({ type: "PostgresClusterCreated", timestamp: "" })).toBe(true);
    expect(isPostgresEvent({ type: "PostgresCatalogChanged", timestamp: "" })).toBe(true);
    expect(isPostgresEvent({ type: "AppUpdated", timestamp: "" })).toBe(false);
  });
});

describe("database grouping", () => {
  const all = [
    database({ app: "a" }),
    database({ app: "b", cluster: "other" }),
    database({ app: "c", cluster: null, ready: false }),
  ];
  it("lists a cluster's databases", () => {
    expect(clusterDatabases(all, "main").map((d) => d.app)).toEqual(["a"]);
  });
  it("lists the unmapped databases apart", () => {
    expect(unmappedDatabases(all).map((d) => d.app)).toEqual(["c"]);
  });
});

describe("unsettledSignature", () => {
  it("is null once nothing is waiting", () => {
    expect(unsettledSignature([cluster()], [database()])).toBeNull();
  });
  it("names a starting cluster", () => {
    expect(unsettledSignature([cluster({ state: "starting" })], [])).toBe("cluster main");
  });
  it("names a mapped database that is not ready, and not an unmapped one", () => {
    expect(
      unsettledSignature([cluster()], [database({ ready: false, not_ready: "no extension" })]),
    ).toBe("database clinic/main: no extension");
    expect(unsettledSignature([cluster()], [database({ cluster: null, ready: false })])).toBeNull();
  });
  it("leaves out a failed or stopped cluster, which no wait will change", () => {
    expect(unsettledSignature([cluster({ state: "failed" })], [])).toBeNull();
    expect(unsettledSignature([cluster({ state: "stopped" })], [])).toBeNull();
  });
  it("changes when a reason changes, so progress is told from a wait going nowhere", () => {
    const before = unsettledSignature([cluster()], [database({ ready: false, not_ready: "one" })]);
    const after = unsettledSignature([cluster()], [database({ ready: false, not_ready: "two" })]);
    expect(before).not.toBe(after);
  });
});

describe("awaitingRestart", () => {
  it("keeps unknown apart from nothing waiting", () => {
    expect(awaitingRestart(cluster({ awaiting_restart_known: false }))).toEqual({ known: false });
    expect(awaitingRestart(cluster())).toEqual({ known: true, waiting: false });
  });
  it("reports what waits", () => {
    const what = { settings: ["shared_buffers"], extensions: ["vector"] };
    expect(awaitingRestart(cluster({ awaiting_restart: what }))).toEqual({
      known: true,
      waiting: true,
      what,
    });
  });
  it("treats empty lists as nothing waiting", () => {
    const what = { settings: [], extensions: [] };
    expect(awaitingRestart(cluster({ awaiting_restart: what }))).toEqual({
      known: true,
      waiting: false,
    });
  });
});

describe("behind", () => {
  it("keeps unknown apart from up to date", () => {
    expect(behind(cluster({ behind_known: false }))).toEqual({ known: false });
    expect(behind(cluster())).toEqual({ known: true, by: null });
    expect(behind(cluster({ behind: "18.4" }))).toEqual({ known: true, by: "18.4" });
  });
});

describe("versionText", () => {
  it("falls back to the major until the version is observed", () => {
    expect(versionText(cluster())).toBe("18.3");
    expect(versionText(cluster({ version: null }))).toBe("18");
  });
});
