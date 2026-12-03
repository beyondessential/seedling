import { describe, expect, it } from "vitest";
import { buildGraphData, isolatedIndices } from "./metricData";
import type { MetricsQueryResult } from "./types";

const T0 = Date.UTC(2026, 11, 3, 0, 0, 0);
const at = (minutes: number) => new Date(T0 + minutes * 60_000).toISOString();
const point = (minutes: number, avg: number, min = avg - 1, max = avg + 1) => ({
  at: at(minutes),
  avg,
  min,
  max,
});
const sec = (minutes: number) => (T0 + minutes * 60_000) / 1000;

function result(series: MetricsQueryResult["series"], step = 60): MetricsQueryResult {
  return { metric: "m", kind: "gauge", step, series };
}

// spec: UI#metric-graphs
describe("buildGraphData", () => {
  it("lays points against their times", () => {
    const data = buildGraphData(
      [{ metric: "m", color: "s1" }],
      [result([{ labels: {}, points: [point(0, 5), point(1, 6)] }])],
    );
    expect(data.xs).toEqual([sec(0), sec(1)]);
    expect(data.series[0].avg).toEqual([5, 6]);
    expect(data.series[0].min).toEqual([4, 5]);
    expect(data.series[0].max).toEqual([6, 7]);
    expect(data.hasPoints).toBe(true);
    expect(data.max).toBe(7);
  });

  it("leaves a null inside an interval with no point rather than joining the points either side", () => {
    const data = buildGraphData(
      [{ metric: "m" }],
      [result([{ labels: {}, points: [point(0, 1), point(1, 2), point(4, 5), point(5, 6)] }])],
    );
    expect(data.xs).toEqual([sec(0), sec(1), sec(2), sec(4), sec(5)]);
    expect(data.series[0].avg).toEqual([1, 2, null, 5, 6]);
    expect(data.series[0].min[2]).toBeNull();
    expect(data.series[0].max[2]).toBeNull();
  });

  it("marks a gap in one series that another series has points across", () => {
    const data = buildGraphData(
      [{ metric: "m", splitBy: "k", order: ["a", "b"] }],
      [
        result([
          { labels: { k: "a" }, points: [point(0, 1), point(1, 1), point(2, 1), point(3, 1)] },
          { labels: { k: "b" }, points: [point(0, 2), point(3, 2)] },
        ]),
      ],
    );
    expect(data.series.map((s) => s.name)).toEqual(["a", "b"]);
    expect(data.series[0].avg).toEqual([1, 1, 1, 1]);
    expect(data.series[1].avg).toEqual([2, null, null, 2]);
  });

  it("does not take consecutive intervals for a gap", () => {
    const data = buildGraphData(
      [{ metric: "m" }],
      [result([{ labels: {}, points: [point(0, 1, 1, 1), point(5, 2, 2, 2), point(10, 3, 3, 3)] }], 300)],
    );
    expect(data.series[0].avg).toEqual([1, 2, 3]);
  });

  it("keeps a series with no points, and reports a graph of none as having none", () => {
    const data = buildGraphData(
      [{ metric: "m", splitBy: "k" }],
      [result([{ labels: { k: "a" }, points: [] }])],
    );
    expect(data.series).toHaveLength(1);
    expect(data.xs).toEqual([]);
    expect(data.hasPoints).toBe(false);
  });

  it("names, colours and orders split series, and keeps the filtered ones out", () => {
    const data = buildGraphData(
      [
        {
          metric: "m",
          splitBy: "q",
          order: ["0.5", "0.99"],
          names: { "0.5": "p50", "0.99": "p99" },
          colors: { "0.5": "q1", "0.99": "q3" },
          filter: (l) => l.q !== "skip",
        },
      ],
      [
        result([
          { labels: { q: "0.99" }, points: [point(0, 3)] },
          { labels: { q: "skip" }, points: [point(0, 9)] },
          { labels: { q: "0.5" }, points: [point(0, 1)] },
        ]),
      ],
    );
    expect(data.series.map((s) => [s.name, s.color])).toEqual([
      ["p50", "q1"],
      ["p99", "q3"],
    ]);
    expect(data.max).toBe(4);
  });

  it("orders unlisted split values naturally and gives them distinct palette colours", () => {
    const data = buildGraphData(
      [{ metric: "m", splitBy: "mp" }],
      [
        result([
          { labels: { mp: "/10" }, points: [point(0, 1)] },
          { labels: { mp: "/2" }, points: [point(0, 1)] },
        ]),
      ],
    );
    expect(data.series.map((s) => s.name)).toEqual(["/2", "/10"]);
    expect(data.series[0].color).not.toBe(data.series[1].color);
  });

  it("draws a reference line without counting its band, and from several queries", () => {
    const data = buildGraphData(
      [
        { metric: "used", name: "used", color: "s1" },
        { metric: "total", name: "total", reference: true },
      ],
      [
        result([{ labels: {}, points: [point(0, 4, 3, 5)] }]),
        result([{ labels: {}, points: [point(0, 10, 10, 10)] }]),
      ],
    );
    expect(data.series.map((s) => [s.name, s.reference, s.color])).toEqual([
      ["used", false, "s1"],
      ["total", true, "reference"],
    ]);
    expect(data.max).toBe(10);
  });
});

describe("isolatedIndices", () => {
  it("finds the values with a gap or an end on each side", () => {
    expect(isolatedIndices([1, null, 2, null, 3, 4, null, 5])).toEqual([0, 2, 7]);
    expect(isolatedIndices([1, 2, 3])).toEqual([]);
    expect(isolatedIndices([null, null])).toEqual([]);
  });
});
