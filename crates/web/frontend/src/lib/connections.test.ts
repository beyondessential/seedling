import { describe, expect, it, vi } from "vitest";
import csv from "../../../../protocol/fixtures/connections.csv?raw";
import json from "../../../../protocol/fixtures/connections.json?raw";
import { exportLines } from "./connections";
import type { MeshConnection } from "./types";

const entries = JSON.parse(json) as MeshConnection[];

// spec: MSHM#connection-log-export
describe("exportLines", () => {
  it("writes the entries as the command line does", async () => {
    const lines = await exportLines(async () => ({ connections: entries, more: false }));
    expect(lines.join("")).toBe(csv);
  });

  it("goes on until there are no older entries", async () => {
    const page = vi.fn(async ({ before }: { limit: number; before?: number }) => {
      const older = entries.filter((e) => before === undefined || e.connection_id < before);
      return { connections: older.slice(0, 1), more: older.length > 1 };
    });
    expect((await exportLines(page)).join("")).toBe(csv);
    expect(page.mock.calls.map(([params]) => params)).toEqual([
      { limit: 500 },
      { limit: 500, before: 12 },
      { limit: 500, before: 9 },
      { limit: 500, before: 7 },
    ]);
  });
});
