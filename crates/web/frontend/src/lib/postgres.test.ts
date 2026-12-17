import { describe, expect, it } from "vitest";
import {
  awaitingRestart,
  behind,
  clusterDatabases,
  isPostgresEvent,
  isSettled,
  unmappedDatabases,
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

describe("isSettled", () => {
  it("is false while a cluster is starting", () => {
    expect(isSettled([cluster({ state: "starting" })], [])).toBe(false);
  });
  it("is false while a mapped database is not ready, but not for an unmapped one", () => {
    expect(isSettled([cluster()], [database({ ready: false })])).toBe(false);
    expect(isSettled([cluster()], [database({ cluster: null, ready: false })])).toBe(true);
  });
  it("is true for a failed cluster, which no wait will change", () => {
    expect(isSettled([cluster({ state: "failed" })], [])).toBe(true);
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
