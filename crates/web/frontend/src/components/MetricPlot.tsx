import { alpha, useTheme } from "@mui/material/styles";
import uPlot from "uplot";
import "uplot/dist/uPlot.min.css";
import { useCallback, useEffect, useRef } from "react";
import { type ColorToken, type GraphData, isolatedIndices } from "../lib/metricData";
import { axisTop, UNITS, type MetricUnit } from "../lib/metricUnits";

const HEIGHT = 140;
const BAND_OPACITY = 0.16;

// The categorical slots are fixed colours, so a series keeps its colour in
// either colour mode; the state colours follow the theme.
const CATEGORICAL: Record<string, string> = {
  s1: "#257de0",
  s2: "#f47230",
  s3: "#00b894",
  s4: "#f2a600",
  s5: "#9c6ade",
  s6: "#c2185b",
  s7: "#8d6e63",
  q1: "#9cc3f0",
  q2: "#4f8fdf",
  q3: "#1d4f94",
  neutral: "#9e9e9e",
};

export function useSeriesColors(): (token: ColorToken) => string {
  const { palette } = useTheme();
  return useCallback(
    (token) => {
      switch (token) {
        case "success":
        case "info":
        case "warning":
        case "error":
          return palette[token].main;
        case "reference":
          return palette.text.disabled;
        default:
          return CATEGORICAL[token];
      }
    },
    [palette],
  );
}

function formatTime(seconds: number, spanSeconds: number): string {
  const date = new Date(seconds * 1000);
  const day = date.toLocaleDateString(undefined, {
    day: "numeric",
    month: "short",
    ...(spanSeconds > 90 * 86400 ? { year: "numeric" } : {}),
  });
  if (spanSeconds > 90 * 86400) return day;
  return `${day}, ${date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })}`;
}

interface Tooltip {
  element: HTMLDivElement;
  show: (u: uPlot, idx: number) => void;
  hide: () => void;
}

function makeTooltip(
  host: HTMLElement,
  data: GraphData,
  colors: string[],
  unit: MetricUnit,
  titleOf: (seconds: number) => string,
  style: { background: string; border: string; color: string; muted: string },
): Tooltip {
  const element = document.createElement("div");
  Object.assign(element.style, {
    position: "absolute",
    pointerEvents: "none",
    zIndex: "2",
    display: "none",
    minWidth: "140px",
    padding: "6px 8px",
    borderRadius: "4px",
    font: "400 0.75rem/1.5 Roboto, Helvetica, Arial, sans-serif",
    background: style.background,
    border: `1px solid ${style.border}`,
    color: style.color,
    boxShadow: "0 2px 4px -1px rgba(0,0,0,0.2), 0 4px 5px 0 rgba(0,0,0,0.14)",
  });
  host.appendChild(element);
  const format = UNITS[unit].format;

  const row = (parts: { dot?: string; text: string; value?: string; muted?: boolean }) => {
    const line = document.createElement("div");
    Object.assign(line.style, { display: "flex", alignItems: "center", gap: "6px", whiteSpace: "nowrap" });
    if (parts.dot) {
      const dot = document.createElement("i");
      Object.assign(dot.style, {
        width: "8px",
        height: "8px",
        borderRadius: "50%",
        background: parts.dot,
        display: "inline-block",
      });
      line.appendChild(dot);
    }
    const label = document.createElement("span");
    label.textContent = parts.text;
    if (parts.muted) label.style.color = style.muted;
    line.appendChild(label);
    if (parts.value !== undefined) {
      const value = document.createElement("span");
      Object.assign(value.style, { marginLeft: "auto", paddingLeft: "12px", fontVariantNumeric: "tabular-nums" });
      value.textContent = parts.value;
      line.appendChild(value);
    }
    return line;
  };

  return {
    element,
    show(u, idx) {
      element.replaceChildren();
      const heading = row({ text: titleOf(data.xs[idx]), muted: true });
      element.appendChild(heading);
      data.series.forEach((s, k) => {
        const avg = s.avg[idx];
        element.appendChild(
          row({
            dot: colors[k],
            text: s.name ?? "",
            value: avg === null ? "no sample" : format(avg),
            muted: avg === null,
          }),
        );
        const lo = s.min[idx];
        const hi = s.max[idx];
        if (!s.reference && avg !== null && lo !== null && hi !== null && data.step > 60) {
          const range = row({ text: `${format(lo)} to ${format(hi)}`, muted: true });
          range.style.paddingLeft = "14px";
          element.appendChild(range);
        }
      });
      element.style.display = "block";
      const left = u.cursor.left ?? 0;
      const top = u.cursor.top ?? 0;
      const width = element.offsetWidth;
      const x = left + 12 + width > u.over.clientWidth ? left - width - 12 : left + 12;
      element.style.left = `${Math.max(0, x)}px`;
      element.style.top = `${top + 12}px`;
    },
    hide() {
      element.style.display = "none";
    },
  };
}

// spec: UI#metric-graphs
/** Draws a graph's series: the average as a line, the span from minimum to
 *  maximum as a band behind it, and a gap wherever the data holds a null. Every
 *  plot of one `syncKey` marks the time the cursor is at on any of them, and
 *  only the plot under the cursor shows its tooltip. */
export function MetricPlot({
  data,
  unit,
  fromSeconds,
  toSeconds,
  syncKey,
}: {
  data: GraphData;
  unit: MetricUnit;
  fromSeconds: number;
  toSeconds: number;
  syncKey: string;
}) {
  const container = useRef<HTMLDivElement>(null);
  const theme = useTheme();
  const colorOf = useSeriesColors();

  useEffect(() => {
    const host = container.current;
    if (!host) return;
    const info = UNITS[unit];
    const colors = data.series.map((s) => colorOf(s.color));
    const muted = theme.palette.text.secondary;

    const series: uPlot.Series[] = [{}];
    const bands: uPlot.Band[] = [];
    const lineColors = new Map<number, string>();
    const columns: (number | null)[][] = [];
    data.series.forEach((s, k) => {
      const base = series.length;
      lineColors.set(base, colors[k]);
      series.push({
        stroke: colors[k],
        width: 1.5,
        dash: s.reference ? [4, 3] : undefined,
        spanGaps: false,
        points: {
          show: true,
          size: 4,
          fill: colors[k],
          filter: (u, si) => isolatedIndices(u.data[si] as (number | null)[]),
        },
      });
      columns.push(s.avg);
      if (!s.reference) {
        for (const edge of [s.max, s.min]) {
          series.push({ stroke: "transparent", width: 1, points: { show: false } });
          columns.push(edge);
        }
        bands.push({
          series: [base + 1, base + 2],
          fill: alpha(colors[k], BAND_OPACITY),
        });
      }
    });

    const span = toSeconds - fromSeconds;
    const tooltipHolder: { current: Tooltip | null } = { current: null };
    let hovered = false;

    const options: uPlot.Options = {
      width: host.clientWidth || 300,
      height: HEIGHT,
      legend: { show: false },
      padding: [8, 8, 0, 0],
      cursor: {
        drag: { x: false, y: false, setScale: false },
        sync: { key: syncKey, scales: ["x", null], setSeries: false },
        points: {
          fill: (_u, si) => (lineColors.has(si) ? theme.palette.background.paper : "transparent"),
          stroke: (_u, si) => lineColors.get(si) ?? "transparent",
        },
      },
      scales: {
        x: { time: true, range: [fromSeconds, toSeconds] },
        y: { range: [0, axisTop(data.max)] },
      },
      axes: [
        {
          stroke: muted,
          font: "10px Roboto, Helvetica, Arial, sans-serif",
          grid: { stroke: theme.palette.divider, width: 1 },
          ticks: { show: false },
        },
        {
          stroke: muted,
          font: "10px Roboto, Helvetica, Arial, sans-serif",
          size: 64,
          grid: { stroke: theme.palette.divider, width: 1 },
          ticks: { show: false },
          ...(info.incrs ? { incrs: info.incrs } : {}),
          values: (_u, splits) => splits.map((v) => info.format(v)),
        },
      ],
      series,
      bands,
      plugins: [
        {
          hooks: {
            init: (u) => {
              u.over.addEventListener("mouseenter", () => {
                hovered = true;
              });
              u.over.addEventListener("mouseleave", () => {
                hovered = false;
                tooltipHolder.current?.hide();
              });
              tooltipHolder.current = makeTooltip(
                u.over,
                data,
                colors,
                unit,
                (x) => formatTime(x, span),
                {
                  background: theme.palette.background.paper,
                  border: theme.palette.divider,
                  color: theme.palette.text.primary,
                  muted,
                },
              );
            },
            setCursor: (u) => {
              const idx = u.cursor.idx;
              if (hovered && idx !== null && idx !== undefined) tooltipHolder.current?.show(u, idx);
              else tooltipHolder.current?.hide();
            },
          },
        },
      ],
    };

    const plot = new uPlot(options, [data.xs, ...columns] as uPlot.AlignedData, host);
    const observer = new ResizeObserver(() => {
      const width = host.clientWidth;
      if (width > 0) plot.setSize({ width, height: HEIGHT });
    });
    observer.observe(host);
    return () => {
      observer.disconnect();
      plot.destroy();
    };
  }, [data, unit, fromSeconds, toSeconds, syncKey, theme, colorOf]);

  return <div ref={container} />;
}
