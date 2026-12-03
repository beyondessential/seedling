// uPlot draws to a canvas and reads `matchMedia` as it loads, neither of which
// jsdom has. Tests stand a recording class in its place.
import type uPlot from "uplot";
import { vi } from "vitest";

export const plots: FakeUPlot[] = [];

export class FakeUPlot {
  destroyed = false;
  setSize = vi.fn();

  constructor(
    readonly options: uPlot.Options,
    readonly data: uPlot.AlignedData,
    readonly host: HTMLElement,
  ) {
    plots.push(this);
  }

  destroy() {
    this.destroyed = true;
  }
}
