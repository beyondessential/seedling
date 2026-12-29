// spec: UI#metric-graphs
export type MetricUnit =
  | "bytes"
  | "bytesPerSecond"
  | "cores"
  | "seconds"
  | "count"
  | "perSecond"
  | "percent"
  | "number";

export interface UnitInfo {
  /** What an axis of this unit measures, shown beside a graph's title. */
  label: string;
  format: (value: number) => string;
  /** Tick spacings an axis of this unit may use; the plot's default where absent. */
  incrs?: number[];
}

const BYTE_UNITS = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

export function formatBytes(value: number): string {
  let v = value;
  let unit = 0;
  while (Math.round(Math.abs(v)) >= 1024 && unit < BYTE_UNITS.length - 1) {
    v /= 1024;
    unit += 1;
  }
  if (unit === 0) return `${Math.round(v)} B`;
  return `${v.toFixed(Math.abs(v) < 10 ? 1 : 0)} ${BYTE_UNITS[unit]}`;
}

const BIT_UNITS = ["bit/s", "kbit/s", "Mbit/s", "Gbit/s", "Tbit/s"];

/** What to divide a rate in bits per second by to show it, and what to call
 *  the result. */
function bitUnit(bits: number): [number, string] {
  let per = 1;
  let unit = 0;
  // Judged as rounded for showing, so that nothing reads as 1000 of a unit.
  while (Number((Math.abs(bits) / per).toFixed(1)) >= 1000 && unit < BIT_UNITS.length - 1) {
    per *= 1000;
    unit += 1;
  }
  return [per, BIT_UNITS[unit]];
}

const oneDecimal = (value: number) => value.toFixed(1).replace(/\.0$/, "");

export function formatBitsPerSecond(bits: number): string {
  const [per, unit] = bitUnit(bits);
  return `${oneDecimal(bits / per)} ${unit}`;
}

/** A rate against the limit it is held to, in the same unit unless that would
 *  show either as nothing when it is not. */
export function formatRateOfLimit(bits: number, limit: number): string {
  const [per, unit] = bitUnit(Math.max(bits, limit));
  const lost = (value: number) => value !== 0 && oneDecimal(value / per) === "0";
  if (lost(bits) || lost(limit)) {
    return `${formatBitsPerSecond(bits)} of ${formatBitsPerSecond(limit)}`;
  }
  return `${oneDecimal(bits / per)} of ${oneDecimal(limit / per)} ${unit}`;
}

export function formatNumber(value: number): string {
  if (value === 0) return "0";
  if (Math.abs(value) < 1) return value.toFixed(2);
  if (Math.abs(value) < 10) return value.toFixed(1).replace(/\.0$/, "");
  return Math.round(value).toString();
}

export function formatSeconds(value: number): string {
  if (Math.abs(value) < 0.9995) return `${(value * 1000).toFixed(Math.abs(value) < 0.01 ? 1 : 0)} ms`;
  return `${value.toFixed(2)} s`;
}

export function formatPercent(share: number): string {
  return `${(share * 100).toFixed(Math.abs(share) < 0.1 ? 1 : 0)}%`;
}

const POWERS_OF_TWO = Array.from({ length: 51 }, (_, e) => 2 ** e);
const WHOLE_NUMBERS = Array.from({ length: 13 }, (_, e) => e)
  .flatMap((e) => [1, 2, 5].map((m) => m * 10 ** e));

export const UNITS: Record<MetricUnit, UnitInfo> = {
  bytes: { label: "bytes", format: formatBytes, incrs: POWERS_OF_TWO },
  bytesPerSecond: {
    label: "bytes per second",
    format: (v) => `${formatBytes(v)}/s`,
    incrs: POWERS_OF_TWO,
  },
  cores: { label: "cores busy", format: (v) => (Math.abs(v) < 1 ? v.toFixed(2) : v.toFixed(1)) },
  seconds: { label: "seconds", format: formatSeconds },
  count: { label: "count", format: (v) => Math.round(v).toString(), incrs: WHOLE_NUMBERS },
  perSecond: { label: "per second", format: (v) => `${formatNumber(v)}/s` },
  percent: { label: "share of time", format: formatPercent },
  number: { label: "average", format: formatNumber },
};

/** The top of a graph's value axis: the greatest value drawn with a little
 *  room above it, and a fixed height where nothing is above zero. */
export function axisTop(max: number): number {
  return max > 0 ? max * 1.05 : 1;
}
