import type { MetricsQueryResult, MetricSeries } from "./types";

/** A colour a graph asks for. State colours come from the theme and the
 *  categorical slots are fixed, so a series keeps its colour in either mode. */
export type ColorToken =
  | "s1"
  | "s2"
  | "s3"
  | "s4"
  | "s5"
  | "s6"
  | "s7"
  | "q1"
  | "q2"
  | "q3"
  | "success"
  | "info"
  | "warning"
  | "error"
  | "neutral"
  | "reference";

const PALETTE: ColorToken[] = ["s1", "s2", "s3", "s4", "s5", "s6", "s7"];

/** What one query of a graph contributes: the series of a metric, as one
 *  drawn series each. */
export interface SeriesSource {
  metric: string;
  /** Label values the query selects series by. */
  labels?: Record<string, string>;
  /** Keeps only the returned series it accepts. */
  filter?: (labels: Record<string, string>) => boolean;
  /** The legend name of the metric's series when it is not split. */
  name?: string;
  color?: ColorToken;
  /** Draws each returned series under the value of this label as its name. */
  splitBy?: string;
  names?: Record<string, string>;
  colors?: Record<string, ColorToken>;
  /** Label values to draw first, in this order. */
  order?: string[];
  /** The legend name is an identifier, set in monospace. */
  mono?: boolean;
  /** A dashed reference line without a band, such as a total. */
  reference?: boolean;
}

export interface DrawnSeries {
  key: string;
  name?: string;
  color: ColorToken;
  mono: boolean;
  reference: boolean;
  /** One value per entry of the graph's `xs`, null where the series has no
   *  point. */
  avg: (number | null)[];
  min: (number | null)[];
  max: (number | null)[];
}

export interface GraphData {
  /** Times in seconds since the epoch, in order. */
  xs: number[];
  series: DrawnSeries[];
  /** The interval between points, in seconds. */
  step: number;
  /** Whether any series has a point. */
  hasPoints: boolean;
  /** The greatest value to be drawn, band edges included. */
  max: number;
}

function seconds(at: string): number {
  return Date.parse(at) / 1000;
}

function naturalCompare(a: string, b: string): number {
  return a.localeCompare(b, undefined, { numeric: true });
}

function orderSplit(
  series: MetricSeries[],
  splitBy: string,
  order: string[] | undefined,
): MetricSeries[] {
  const rank = (s: MetricSeries) => {
    const i = order?.indexOf(s.labels[splitBy] ?? "") ?? -1;
    return i < 0 ? Number.MAX_SAFE_INTEGER : i;
  };
  return [...series].sort(
    (a, b) =>
      rank(a) - rank(b) ||
      naturalCompare(a.labels[splitBy] ?? "", b.labels[splitBy] ?? ""),
  );
}

/** For a series with points at `ats`, `step` seconds apart where it has any, a
 *  time at which it has no point inside each hole between two of its points. */
function holes(ats: number[], step: number): number[] {
  const out: number[] = [];
  for (let i = 1; i < ats.length; i++) {
    if (ats[i] - ats[i - 1] > step * 1.5) out.push(ats[i - 1] + step);
  }
  return out;
}

// spec: UI#metric-graphs
/** Lays the results of a graph's queries out against one shared list of times.
 *  A time at which a series has no point holds null for it, and a time is
 *  added inside every run of intervals a series lacks, so that a plot breaks
 *  its line there rather than joining the points either side. */
export function buildGraphData(sources: SeriesSource[], results: MetricsQueryResult[]): GraphData {
  const drawn: { source: SeriesSource; series: MetricSeries; step: number }[] = [];
  sources.forEach((source, i) => {
    const result = results[i];
    const kept = result.series.filter((s) => source.filter?.(s.labels) ?? true);
    const ordered = source.splitBy ? orderSplit(kept, source.splitBy, source.order) : kept;
    for (const series of ordered) drawn.push({ source, series, step: result.step });
  });

  const times = new Set<number>();
  for (const { series, step } of drawn) {
    const ats = series.points.map((p) => seconds(p.at));
    for (const at of ats) times.add(at);
    for (const at of holes(ats, step)) times.add(at);
  }
  const xs = [...times].sort((a, b) => a - b);
  const index = new Map(xs.map((x, i) => [x, i]));

  let paletteNext = 0;
  let max = 0;
  let hasPoints = false;
  const series: DrawnSeries[] = drawn.map(({ source, series: s }, n) => {
    const value = source.splitBy ? (s.labels[source.splitBy] ?? "") : undefined;
    const name =
      value === undefined ? source.name : (source.names?.[value] ?? value);
    const color: ColorToken = source.reference
      ? "reference"
      : ((value === undefined ? undefined : source.colors?.[value]) ??
        source.color ??
        PALETTE[paletteNext++ % PALETTE.length]);
    const avg: (number | null)[] = xs.map(() => null);
    const min = [...avg];
    const hi = [...avg];
    for (const p of s.points) {
      const i = index.get(seconds(p.at));
      if (i === undefined) continue;
      avg[i] = p.avg;
      min[i] = p.min;
      hi[i] = p.max;
      max = Math.max(max, source.reference ? p.avg : p.max);
      hasPoints = true;
    }
    return {
      key: `${n}:${JSON.stringify(s.labels)}`,
      name,
      color,
      mono: source.mono ?? false,
      reference: source.reference ?? false,
      avg,
      min,
      max: hi,
    };
  });

  return {
    xs,
    series,
    step: Math.max(0, ...results.map((r) => r.step)),
    hasPoints,
    max,
  };
}

/** Indices of the values with a null on each side, which a line cannot show. */
export function isolatedIndices(values: (number | null)[]): number[] {
  const out: number[] = [];
  values.forEach((v, i) => {
    if (v !== null && values[i - 1] == null && values[i + 1] == null) out.push(i);
  });
  return out;
}
