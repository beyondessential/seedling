import { Box, Paper, Skeleton, Typography } from "@mui/material";
import { type ReactNode, useMemo } from "react";
import type { OiQueryError } from "../hooks/useOi";
import { useMetricsQueries, useMetricsQuery } from "../hooks/useMetricsQuery";
import { buildGraphData, type GraphData } from "../lib/metricData";
import type { GraphSpec } from "../lib/metricGraphs";
import { UNITS } from "../lib/metricUnits";
import { OiErrorAlert } from "./OiErrorAlert";
import { MetricPlot, useSeriesColors } from "./MetricPlot";
import { useMetricsRange } from "./MetricsSection";

const PLOT_HEIGHT = 140;

function Legend({ data }: { data: GraphData }) {
  const colorOf = useSeriesColors();
  return (
    <Box
      sx={{
        display: "flex",
        flexWrap: "wrap",
        gap: "2px 12px",
        minHeight: 20,
        fontSize: "0.75rem",
        lineHeight: "20px",
        color: "text.secondary",
      }}
    >
      {data.series.map((s) => (
        <Box key={s.key} component="span" sx={{ display: "inline-flex", alignItems: "center", gap: 0.5 }}>
          <Box
            component="i"
            sx={{
              display: "inline-block",
              width: 12,
              height: 0,
              borderTop: `2px ${s.reference ? "dashed" : "solid"} ${colorOf(s.color)}`,
            }}
          />
          <span style={s.mono ? { fontFamily: "monospace" } : undefined}>{s.name}</span>
        </Box>
      ))}
    </Box>
  );
}

// spec: UI#metric-graphs
/** One graph over the page's shared range, from the range queries of its
 *  sources. A query that fails shows its error where the graph would be. */
export function MetricGraph(spec: GraphSpec) {
  // A graph runs a query per source, so one whose sources change in number is
  // a different graph and is mounted afresh.
  return <Graph key={spec.sources.length} {...spec} />;
}

function Graph({ title, subject, unit, sources }: GraphSpec) {
  const range = useMetricsRange();
  const from = new Date(range.fromMs).toISOString();
  const to = new Date(range.toMs).toISOString();
  const queries = useMetricsQueries(
    sources.map((s) => ({ metric: s.metric, labels: s.labels, from, to })),
  );

  const errors = queries.flatMap((q) => (q.error ? [q.error] : []));
  const results = queries.map((q) => q.data);
  const sourcesKey = JSON.stringify(sources, (_k, v) => (typeof v === "function" ? undefined : v));
  const data = useMemo(
    () => {
      const loaded = results.flatMap((r) => (r ? [r] : []));
      return loaded.length === results.length ? buildGraphData(sources, loaded) : null;
    },
    // `sourcesKey` stands for `sources`, whose identity changes on every render.
    [sourcesKey, ...results],
  );

  let body: ReactNode;
  if (errors.length > 0) {
    body = errors.map((e, i) => <OiErrorAlert key={i} error={e} />);
  } else if (!data) {
    body = <Skeleton variant="rectangular" height={PLOT_HEIGHT} />;
  } else if (!data.hasPoints) {
    body = (
      <Box sx={{ height: PLOT_HEIGHT, display: "flex", alignItems: "center", justifyContent: "center" }}>
        <Typography variant="caption" sx={{ color: "text.secondary" }}>
          No samples in this range.
        </Typography>
      </Box>
    );
  } else {
    body = (
      <MetricPlot
        data={data}
        unit={unit}
        fromSeconds={range.fromMs / 1000}
        toSeconds={range.toMs / 1000}
        syncKey={range.syncKey}
      />
    );
  }

  return (
    <Paper variant="outlined" sx={{ p: 1.5, pb: 0.75, minWidth: 0 }}>
      <Box sx={{ display: "flex", alignItems: "baseline", gap: 0.75 }}>
        <Typography variant="body2" sx={{ fontWeight: 500 }}>
          {title}
        </Typography>
        {subject && (
          <Typography variant="body2" sx={{ fontFamily: "monospace" }}>
            {subject}
          </Typography>
        )}
        <Typography variant="caption" sx={{ color: "text.secondary" }}>
          {UNITS[unit].label}
        </Typography>
      </Box>
      <Box sx={{ minHeight: 20 }}>
        {errors.length === 0 && data && data.series.length >= 2 && (
          <Legend data={data} />
        )}
      </Box>
      {body}
    </Paper>
  );
}

/** The values a label takes across the series of `metric`, found with a query
 *  of its own. `values` is null until the query has answered. Only the series'
 *  labels are read, so the query asks for a step spanning the whole range, for
 *  as few points as the server will answer with. */
export function useLabelValues(
  metric: string,
  label: string,
  options: {
    labels?: Record<string, string>;
    filter?: (labels: Record<string, string>) => boolean;
  } = {},
): { values: string[] | null; error: OiQueryError | null } {
  const range = useMetricsRange();
  const query = useMetricsQuery({
    metric,
    labels: options.labels,
    from: new Date(range.fromMs).toISOString(),
    to: new Date(range.toMs).toISOString(),
    step: Math.ceil((range.toMs - range.fromMs) / 1000),
  });
  // Held across renders: a new object would be announced as a new error.
  const error = useMemo(
    () => query.error && { ...query.error, message: `${metric}: ${query.error.message}` },
    [query.error, metric],
  );
  if (error) return { values: null, error };
  if (!query.data) return { values: null, error: null };
  const values = [
    ...new Set(
      query.data.series
        .filter((s) => options.filter?.(s.labels) ?? true)
        .flatMap((s) => (s.labels[label] ? [s.labels[label]] : [])),
    ),
  ].sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
  return { values, error: null };
}

// spec: UI#metric-graphs
/** The graphs `render` gives for each value of a label that the series of
 *  `metric` hold. */
export function PerLabelGraphs({
  metric,
  label,
  render,
}: {
  metric: string;
  label: string;
  render: (value: string) => GraphSpec[];
}) {
  const { values, error } = useLabelValues(metric, label);
  if (error) {
    return (
      <Box sx={{ gridColumn: "1 / -1" }}>
        <OiErrorAlert error={error} />
      </Box>
    );
  }
  return (
    <>
      {values?.flatMap((value) =>
        render(value).map((spec) => <MetricGraph key={`${value}/${spec.title}`} {...spec} />),
      )}
    </>
  );
}
