import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import type uPlot from "uplot";
import { beforeEach, describe, expect, it } from "vitest";
import type { GraphSpec } from "../lib/metricGraphs";
import type { MetricsQueryParams, MetricsQueryResult } from "../lib/types";
import { renderWithSession } from "../test/harness";
import { type FakeUPlot, plots } from "../test/uplotMock";
import { MetricGraph, PerLabelGraphs } from "./MetricGraph";
import { MetricsSection } from "./MetricsSection";

const T0 = Date.UTC(2026, 11, 3, 0, 0, 0);
const pt = (minutes: number, avg: number, min = avg, max = avg) => ({
  at: new Date(T0 + minutes * 60_000).toISOString(),
  avg,
  min,
  max,
});

const answer = (
  series: MetricsQueryResult["series"],
  metric = "m",
  step = 60,
): MetricsQueryResult => ({ metric, kind: "gauge", step, series });

const MEMORY: GraphSpec = {
  title: "Memory",
  unit: "bytes",
  sources: [
    { metric: "used", name: "used", color: "s1" },
    { metric: "total", name: "total", reference: true },
  ],
};

const SINGLE: GraphSpec = {
  title: "Disk busy",
  unit: "percent",
  sources: [{ metric: "busy", color: "s1" }],
};

function mount(
  specs: GraphSpec[],
  fixtures: Record<string, unknown> = {},
  extra?: React.ReactNode,
) {
  return renderWithSession(
    <MetricsSection>
      {specs.map((s) => (
        <MetricGraph key={s.title} {...s} />
      ))}
      {extra}
    </MetricsSection>,
    { fixtures },
  );
}

const queriesTo = (request: ReturnType<typeof mount>["request"]) =>
  request.mock.calls
    .filter((c) => c[0] === "/metrics/query")
    .map((c) => c[1] as MetricsQueryParams);

beforeEach(() => {
  plots.length = 0;
});

// spec: UI#metric-graphs
describe("MetricGraph", () => {
  it("queries each source over the page's range", async () => {
    const { request } = mount([MEMORY], {
      "/metrics/query": (p: MetricsQueryParams) => answer([{ labels: {}, points: [pt(0, 1)] }], p.metric),
    });
    await waitFor(() => expect(plots).toHaveLength(1));
    const params = queriesTo(request);
    expect(params.map((p) => p.metric).sort()).toEqual(["total", "used"]);
    const day = Date.parse(params[0].to!) - Date.parse(params[0].from);
    expect(day).toBe(86400 * 1000);
  });

  it("hands the plot a gap as a null, so the points either side are not joined", async () => {
    mount([SINGLE], {
      "/metrics/query": () => answer([{ labels: {}, points: [pt(0, 1), pt(1, 2), pt(5, 3)] }]),
    });
    await waitFor(() => expect(plots).toHaveLength(1));
    const [xs, avg, hi, lo] = plots[0].data as (number | null)[][];
    expect(xs).toHaveLength(4);
    expect(avg).toEqual([1, 2, null, 3]);
    expect(hi[2]).toBeNull();
    expect(lo[2]).toBeNull();
    expect(plots[0].options.series?.[1].spanGaps).toBe(false);
  });

  it("draws the band between the minimum and the maximum behind the average", async () => {
    mount([SINGLE], {
      "/metrics/query": () => answer([{ labels: {}, points: [pt(0, 5, 3, 8)] }]),
    });
    await waitFor(() => expect(plots).toHaveLength(1));
    const [, avg, hi, lo] = plots[0].data as number[][];
    expect([avg[0], hi[0], lo[0]]).toEqual([5, 8, 3]);
    expect(plots[0].options.bands).toHaveLength(1);
    expect(plots[0].options.bands?.[0].series).toEqual([2, 3]);
  });

  it("shows a legend for two or more series and none for one", async () => {
    mount([MEMORY, SINGLE], {
      "/metrics/query": (p: MetricsQueryParams) => answer([{ labels: {}, points: [pt(0, 1)] }], p.metric),
    });
    await waitFor(() => expect(plots).toHaveLength(2));
    const memory = screen.getByText("Memory").closest(".MuiPaper-root") as HTMLElement;
    expect(within(memory).getByText("used")).toBeTruthy();
    expect(within(memory).getByText("total")).toBeTruthy();
    const busy = screen.getByText("Disk busy").closest(".MuiPaper-root") as HTMLElement;
    expect(busy.querySelector("i")).toBeNull();
  });

  it("shows the unit of its axis", async () => {
    mount([MEMORY, SINGLE]);
    expect(await screen.findByText("bytes")).toBeTruthy();
    expect(screen.getByText("share of time")).toBeTruthy();
  });

  it("shows the error of a failed query rather than an empty graph", async () => {
    mount([MEMORY], {
      "/metrics/query": (p: MetricsQueryParams) =>
        p.metric === "total"
          ? { ok: false, error: { code: "internal", message: "store unreadable" } }
          : answer([{ labels: {}, points: [pt(0, 1)] }], p.metric),
    });
    expect(await screen.findByText(/store unreadable/)).toBeTruthy();
    expect(plots).toHaveLength(0);
    expect(screen.queryByText(/No samples/)).toBeNull();
  });

  it("says so, rather than drawing nothing, when the range holds no sample", async () => {
    mount([SINGLE], { "/metrics/query": () => answer([{ labels: {}, points: [] }]) });
    expect(await screen.findByText("No samples in this range.")).toBeTruthy();
    expect(plots).toHaveLength(0);
  });

  it("queries every source when its sources change in number", async () => {
    function Growing() {
      const [spec, setSpec] = useState(SINGLE);
      return (
        <>
          <button onClick={() => setSpec({ ...MEMORY, title: SINGLE.title })}>more</button>
          <MetricGraph {...spec} />
        </>
      );
    }
    const { request } = renderWithSession(
      <MetricsSection>
        <Growing />
      </MetricsSection>,
      {
        fixtures: {
          "/metrics/query": (p: MetricsQueryParams) =>
            answer([{ labels: {}, points: [pt(0, 1)] }], p.metric),
        },
      },
    );
    await waitFor(() => expect(plots).toHaveLength(1));
    fireEvent.click(screen.getByText("more"));
    await waitFor(() =>
      expect(queriesTo(request).map((p) => p.metric)).toEqual(
        expect.arrayContaining(["busy", "used", "total"]),
      ),
    );
    expect(await screen.findByText("total")).toBeTruthy();
  });
});

describe("range", () => {
  it("offers 1d, 9d, 45d and 450d, with 1d selected on load", async () => {
    mount([SINGLE]);
    const buttons = await screen.findAllByRole("button", { pressed: false });
    expect(buttons.map((b) => b.textContent)).toEqual(["9d", "45d", "450d"]);
    expect(screen.getByRole("button", { name: "1d", pressed: true })).toBeTruthy();
  });

  it("re-queries every graph over the range chosen", async () => {
    const { request } = mount([MEMORY, SINGLE], {
      "/metrics/query": (p: MetricsQueryParams) => answer([{ labels: {}, points: [pt(0, 1)] }], p.metric),
    });
    await waitFor(() => expect(plots).toHaveLength(2));
    request.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "9d" }));
    await waitFor(() => expect(queriesTo(request)).toHaveLength(3));
    for (const p of queriesTo(request)) {
      expect(Date.parse(p.to!) - Date.parse(p.from)).toBe(9 * 86400 * 1000);
    }
    expect(screen.getByRole("button", { name: "9d", pressed: true })).toBeTruthy();
  });

  it("hides its buttons when the section is collapsed", async () => {
    mount([SINGLE]);
    expect(await screen.findByRole("button", { name: "1d" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Metrics" }));
    expect(screen.queryByRole("button", { name: "1d" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Metrics" }));
    expect(screen.getByRole("button", { name: "1d" })).toBeTruthy();
  });
});

interface CursorHooks {
  init: (u: uPlot, options: uPlot.Options) => void;
  setCursor: (u: uPlot) => void;
}

const cursorHooks = (plot: FakeUPlot) => plot.options.plugins?.[0].hooks as unknown as CursorHooks;

describe("shared cursor", () => {
  const cursorSync = (plot: FakeUPlot) => plot.options.cursor?.sync;

  it("joins every graph of a page under one key, matching times by value", async () => {
    mount([MEMORY, SINGLE], {
      "/metrics/query": (p: MetricsQueryParams) => answer([{ labels: {}, points: [pt(0, 1)] }], p.metric),
    });
    await waitFor(() => expect(plots).toHaveLength(2));
    const [a, b] = plots.map(cursorSync);
    expect(a?.key).toBeTruthy();
    expect(a?.key).toBe(b?.key);
    expect(a?.scales).toEqual(["x", null]);
  });

  it("gives separate pages separate keys", async () => {
    const answerOne = {
      "/metrics/query": () => answer([{ labels: {}, points: [pt(0, 1)] }]),
    };
    mount([SINGLE], answerOne);
    await waitFor(() => expect(plots).toHaveLength(1));
    mount([SINGLE], answerOne);
    await waitFor(() => expect(plots).toHaveLength(2));
    expect(cursorSync(plots[0])?.key).not.toBe(cursorSync(plots[1])?.key);
  });

  it("gives every graph the same time axis", async () => {
    mount([MEMORY, SINGLE], {
      "/metrics/query": (p: MetricsQueryParams) => answer([{ labels: {}, points: [pt(0, 1)] }], p.metric),
    });
    await waitFor(() => expect(plots).toHaveLength(2));
    expect(plots[0].options.scales?.x?.range).toEqual(plots[1].options.scales?.x?.range);
  });

  it("shows the tooltip only on the graph the pointer is over", async () => {
    mount([SINGLE], {
      "/metrics/query": () => answer([{ labels: {}, points: [pt(0, 0.5), pt(1, 0.25)] }]),
    });
    await waitFor(() => expect(plots).toHaveLength(1));
    const plugin = cursorHooks(plots[0]);
    const over = document.createElement("div");
    const u = { over, cursor: { idx: 1, left: 10, top: 10 } } as unknown as uPlot;
    act(() => plugin.init(u, {} as uPlot.Options));
    const tooltip = over.firstElementChild as HTMLElement;

    // A synced graph has a cursor index without a pointer over it.
    act(() => plugin.setCursor(u));
    expect(tooltip.style.display).toBe("none");

    act(() => {
      over.dispatchEvent(new MouseEvent("mouseenter"));
      plugin.setCursor(u);
    });
    expect(tooltip.style.display).toBe("block");
    expect(tooltip.textContent).toContain("25%");

    act(() => over.dispatchEvent(new MouseEvent("mouseleave")));
    expect(tooltip.style.display).toBe("none");
  });

  it("names a time with no sample in the tooltip rather than leaving it blank", async () => {
    mount([SINGLE], {
      "/metrics/query": () => answer([{ labels: {}, points: [pt(0, 0.5), pt(3, 0.25)] }]),
    });
    await waitFor(() => expect(plots).toHaveLength(1));
    const plugin = cursorHooks(plots[0]);
    const over = document.createElement("div");
    const u = { over, cursor: { idx: 1, left: 10, top: 10 } } as unknown as uPlot;
    act(() => plugin.init(u, {} as uPlot.Options));
    act(() => {
      over.dispatchEvent(new MouseEvent("mouseenter"));
      plugin.setCursor(u);
    });
    expect(over.textContent).toContain("no sample");
  });
});

describe("PerLabelGraphs", () => {
  it("draws a graph for each value of the label, and the error of a failed discovery", async () => {
    renderWithSession(
      <MetricsSection>
        <PerLabelGraphs
          metric="disk"
          label="device"
          render={(device) => [{ ...SINGLE, title: "Disk busy", subject: device }]}
        />
      </MetricsSection>,
      {
        fixtures: {
          "/metrics/query": (p: MetricsQueryParams) =>
            answer(
              [
                { labels: { device: "sda" }, points: [pt(0, 1)] },
                { labels: { device: "nvme0n1" }, points: [pt(0, 1)] },
              ],
              p.metric,
            ),
        },
      },
    );
    expect(await screen.findByText("nvme0n1")).toBeTruthy();
    expect(screen.getByText("sda")).toBeTruthy();
  });

  it("asks for one interval spanning the range when finding the values", async () => {
    const { request } = renderWithSession(
      <MetricsSection>
        <PerLabelGraphs
          metric="disk"
          label="device"
          render={(device) => [{ ...SINGLE, title: "Disk busy", subject: device }]}
        />
      </MetricsSection>,
      {
        fixtures: {
          "/metrics/query": (p: MetricsQueryParams) =>
            answer([{ labels: { device: "sda" }, points: [pt(0, 1)] }], p.metric),
        },
      },
    );
    expect(await screen.findByText("sda")).toBeTruthy();
    const discovery = () => queriesTo(request).filter((p) => p.metric === "disk");
    const spans = (p: MetricsQueryParams) => p.step! * 1000 >= Date.parse(p.to!) - Date.parse(p.from);
    expect(discovery()).not.toHaveLength(0);
    expect(discovery().every(spans)).toBe(true);
    expect(queriesTo(request).find((p) => p.metric === "busy")?.step).toBeUndefined();

    request.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "450d" }));
    await waitFor(() => expect(discovery()).toHaveLength(1));
    expect(discovery()[0].step).toBe(450 * 86400);
  });

  it("shows an error when it cannot find the values", async () => {
    renderWithSession(
      <MetricsSection>
        <PerLabelGraphs metric="disk" label="device" render={() => []} />
      </MetricsSection>,
      {
        fixtures: {
          "/metrics/query": { ok: false, error: { code: "internal", message: "no store" } },
        },
      },
    );
    expect(await screen.findByText(/no store/)).toBeTruthy();
  });
});

// spec: UI#metric-graphs
describe("PerLabelGraphs", () => {
  it("leaves a lasting error's alert in place when it renders again", async () => {
    function Rerendering() {
      const [renders, setRenders] = useState(0);
      return (
        <>
          <button onClick={() => setRenders(renders + 1)}>render again {renders}</button>
          <PerLabelGraphs metric="busy" label="device" render={() => []} />
        </>
      );
    }
    mount(
      [],
      { "/metrics/query": { ok: false, error: { code: "internal", message: "no metrics" } } },
      <Rerendering />,
    );
    const alert = await screen.findByRole("alert");
    fireEvent.click(screen.getByRole("button", { name: "render again 0" }));
    expect(screen.getByRole("button", { name: "render again 1" })).toBeTruthy();
    expect(screen.getByRole("alert")).toBe(alert);
  });
});
