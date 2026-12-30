import { describe, expect, it } from "vitest";
import {
  axisTop,
  formatBitsPerSecond,
  formatBytes,
  formatRateOfLimit,
  formatSeconds,
  UNITS,
} from "./metricUnits";

describe("unit formatters", () => {
  it("formats bytes in binary units", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KiB");
    expect(formatBytes(3.5 * 1024 ** 3)).toBe("3.5 GiB");
    expect(formatBytes(12.8 * 1024 ** 3)).toBe("13 GiB");
    expect(formatBytes(48 * 1024 ** 2)).toBe("48 MiB");
  });

  it("formats rates with their base unit", () => {
    expect(UNITS.bytesPerSecond.format(2 * 1024 ** 2)).toBe("2.0 MiB/s");
    expect(UNITS.perSecond.format(0.25)).toBe("0.25/s");
    expect(UNITS.perSecond.format(38.4)).toBe("38/s");
  });

  it("gives a rate and its limit one unit, unless either would read as nothing", () => {
    expect(formatRateOfLimit(3_400_000, 10_000_000)).toBe("3.4 of 10 Mbit/s");
    expect(formatRateOfLimit(0, 10_000_000)).toBe("0 of 10 Mbit/s");
    expect(formatRateOfLimit(40_000_000, 1_000_000_000)).toBe("40 Mbit/s of 1 Gbit/s");
    expect(formatRateOfLimit(2_000_000_000, 1_000_000)).toBe("2 Gbit/s of 1 Mbit/s");
  });

  it("moves a bit rate to the next unit rather than showing 1000 of one", () => {
    expect(formatBitsPerSecond(999)).toBe("999 bit/s");
    expect(formatBitsPerSecond(999_940)).toBe("999.9 kbit/s");
    expect(formatBitsPerSecond(999_960)).toBe("1 Mbit/s");
    expect(formatBitsPerSecond(999_960_000)).toBe("1 Gbit/s");
    expect(formatRateOfLimit(500_000, 999_960)).toBe("0.5 of 1 Mbit/s");
  });

  it("does the same for bytes and durations", () => {
    expect(formatBytes(1023.7)).toBe("1.0 KiB");
    expect(formatBytes(1024 ** 2 - 1)).toBe("1.0 MiB");
    expect(formatSeconds(0.9996)).toBe("1.00 s");
  });

  it("formats cores, counts, shares and durations", () => {
    expect(UNITS.cores.format(0.04)).toBe("0.04");
    expect(UNITS.cores.format(2.46)).toBe("2.5");
    expect(UNITS.count.format(3.2)).toBe("3");
    expect(UNITS.percent.format(0.07)).toBe("7.0%");
    expect(UNITS.percent.format(0.5)).toBe("50%");
    expect(formatSeconds(0.0008)).toBe("0.8 ms");
    expect(formatSeconds(0.041)).toBe("41 ms");
    expect(formatSeconds(1.5)).toBe("1.50 s");
  });

  it("gives an axis room above its greatest value, and a height where there is none", () => {
    expect(axisTop(100)).toBeGreaterThan(100);
    expect(axisTop(0)).toBe(1);
  });
});
