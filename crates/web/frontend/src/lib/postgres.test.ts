import { describe, expect, it } from "vitest";
import {
  awaitingRestart,
  behind,
  budgetForm,
  clusterDatabases,
  connectionsText,
  isPostgresEvent,
  parseEnv,
  parseWeight,
  textLines,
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
    const what = { settings: ["shared_buffers"], extensions: ["vector"], shared_memory: false };
    expect(awaitingRestart(cluster({ awaiting_restart: what }))).toEqual({
      known: true,
      waiting: true,
      what,
    });
  });
  it("reports shared memory waiting by itself", () => {
    const what = { settings: [], extensions: [], shared_memory: true };
    expect(awaitingRestart(cluster({ awaiting_restart: what }))).toEqual({
      known: true,
      waiting: true,
      what,
    });
  });
  it("keeps an unread shared memory limit apart from nothing waiting", () => {
    const what = { settings: [], extensions: [], shared_memory: null };
    expect(awaitingRestart(cluster({ awaiting_restart: what }))).toEqual({ known: false });
    const alongside = { settings: ["work_mem"], extensions: [], shared_memory: null };
    expect(awaitingRestart(cluster({ awaiting_restart: alongside }))).toEqual({
      known: true,
      waiting: true,
      what: alongside,
    });
  });
  it("treats empty lists as nothing waiting", () => {
    const what = { settings: [], extensions: [], shared_memory: false };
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

describe("connectionsText", () => {
  it("gives the count, the capacity and the minimum", () => {
    expect(connectionsText(cluster())).toBe("120 of 300 (minimum 1)");
  });
  it("reads as unknown where the runtime has no tuning, never as none", () => {
    expect(connectionsText(cluster({ connections: null }))).toBe("—");
  });
});

describe("textLines", () => {
  it("trims each line and drops the blank ones", () => {
    expect(textLines(" lib \n\n lib/extra\n")).toEqual(["lib", "lib/extra"]);
    expect(textLines("  \n ")).toEqual([]);
  });
});

describe("parseEnv", () => {
  it("reads NAME=value lines, keeping the value as written", () => {
    expect(parseEnv("A=1\nB = two words ")).toEqual({ A: "1", B: " two words " });
  });
  it("skips blank lines", () => {
    expect(parseEnv("\nA=1\n\n")).toEqual({ A: "1" });
  });
  it("keeps an = in the value", () => {
    expect(parseEnv("A=b=c")).toEqual({ A: "b=c" });
  });
  it("names the line that is not NAME=value", () => {
    expect(parseEnv("A=1\noops")).toBe('"oops" is not NAME=value');
    expect(parseEnv("=1")).toBe('"=1" is not NAME=value');
  });
});

describe("parseWeight", () => {
  it("is undefined for a blank field, which leaves the weight as it is", () => {
    expect(parseWeight("  ")).toBeUndefined();
  });
  it("takes a number above 0", () => {
    expect(parseWeight("0.5")).toBe(0.5);
  });
  it("is null for what is not a weight", () => {
    for (const bad of ["0", "-1", "lots", "Infinity"]) expect(parseWeight(bad)).toBeNull();
  });
});

describe("budgetForm", () => {
  const form = (memory: string, processors: string) => budgetForm({ memory, processors });

  it("asks for nothing while both fields are blank", () => {
    expect(form("", "")).toEqual({ request: {}, problems: {}, given: false });
  });
  it("sends only the field that was given", () => {
    expect(form("4Gi", "")).toEqual({
      request: { memory: 4 * 1024 ** 3 },
      problems: {},
      given: true,
    });
    expect(form("", "2")).toEqual({ request: { processors: 2 }, problems: {}, given: true });
  });
  it("puts a problem under the field it belongs to, leaving the other usable", () => {
    expect(form("lots", "2")).toEqual({
      request: { processors: 2 },
      problems: { memory: "Must be a quantity, such as 512Mi or 1.5G" },
      given: true,
    });
    expect(form("4Gi", "2.5").problems).toEqual({
      processors: "Must be a whole number greater than 0",
    });
  });
  it("refuses an amount that is not above 0", () => {
    expect(form("0", "").problems).toEqual({ memory: "Must be greater than 0" });
    expect(form("", "0").problems).toEqual({
      processors: "Must be a whole number greater than 0",
    });
  });
});
