import { Box, ToggleButton, ToggleButtonGroup, Typography } from "@mui/material";
import type { SxProps, Theme } from "@mui/material/styles";
import {
  createContext,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";
import { CollapsibleSection } from "./CollapsibleSection";

// spec: UI#metric-graphs
/** The ranges the operator can pick, each the longest range a resolution the
 *  runtime keeps covers. */
export const METRIC_RANGES = [
  { label: "1d", seconds: 86400 },
  { label: "9d", seconds: 9 * 86400 },
  { label: "45d", seconds: 45 * 86400 },
  { label: "450d", seconds: 450 * 86400 },
] as const;

export interface MetricsRange {
  /** The selected range's label. */
  label: string;
  setLabel: (label: string) => void;
  /** The range's bounds, in milliseconds since the epoch, fixed until the
   *  operator picks another range or refreshes. */
  fromMs: number;
  toMs: number;
  /** Joins the graphs of one page, so that they share a cursor. */
  syncKey: string;
}

const MetricsRangeContext = createContext<MetricsRange | null>(null);

export function useMetricsRange(): MetricsRange {
  const range = useContext(MetricsRangeContext);
  if (!range) throw new Error("a metric graph must be inside a MetricsSection");
  return range;
}

function now(): number {
  return Math.floor(Date.now() / 1000) * 1000;
}

function MetricsRangeProvider({
  refreshKey,
  showing,
  children,
}: {
  refreshKey: number;
  /** Whether the graphs are on show: they stay mounted when the section is
   *  closed, and moving the range would have each of them query again. */
  showing: boolean;
  children: ReactNode;
}) {
  const [label, setLabelState] = useState<string>(METRIC_RANGES[0].label);
  const [toMs, setToMs] = useState(now);
  const syncKey = useId();

  const setLabel = useCallback((next: string) => {
    setLabelState(next);
    setToMs(now());
  }, []);

  useEffect(() => {
    if (refreshKey > 0 && showing) setToMs(now());
  }, [refreshKey, showing]);

  const value = useMemo<MetricsRange>(() => {
    const seconds = METRIC_RANGES.find((r) => r.label === label)?.seconds ?? 86400;
    return { label, setLabel, fromMs: toMs - seconds * 1000, toMs, syncKey };
  }, [label, setLabel, toMs, syncKey]);

  return <MetricsRangeContext.Provider value={value}>{children}</MetricsRangeContext.Provider>;
}

function RangeButtons() {
  const { label, setLabel } = useMetricsRange();
  return (
    <ToggleButtonGroup
      size="small"
      exclusive
      value={label}
      onChange={(_, next: string | null) => next && setLabel(next)}
      aria-label="Range"
    >
      {METRIC_RANGES.map((r) => (
        <ToggleButton key={r.label} value={r.label} sx={{ py: 0.25, px: 1.25, lineHeight: 1.75 }}>
          {r.label}
        </ToggleButton>
      ))}
    </ToggleButtonGroup>
  );
}

/** The Metrics section of a page: one range for all its graphs, chosen with
 *  the buttons in its heading. `refreshKey` moves the range's end to the
 *  present whenever it changes, and while the section is closed waits until
 *  it is opened again. */
export function MetricsSection({
  refreshKey = 0,
  sx,
  variant,
  children,
}: {
  refreshKey?: number;
  sx?: SxProps<Theme>;
  variant?: "h6" | "subtitle1";
  children: ReactNode;
}) {
  const [showing, setShowing] = useState(true);
  return (
    <MetricsRangeProvider refreshKey={refreshKey} showing={showing}>
      <CollapsibleSection
        title="Metrics"
        variant={variant}
        sx={sx}
        action={<RangeButtons />}
        hideActionWhenCollapsed
        onExpandedChange={setShowing}
      >
        {children}
      </CollapsibleSection>
    </MetricsRangeProvider>
  );
}

/** A heading over a grid of graphs. */
export function MetricGroup({ heading, children }: { heading: ReactNode; children: ReactNode }) {
  return (
    <Box sx={{ "& + &": { mt: 2 } }}>
      <Typography variant="body2" sx={{ fontWeight: 500, color: "text.secondary", mb: 1 }}>
        {heading}
      </Typography>
      <Box
        sx={{
          display: "grid",
          gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr" },
          gap: 2,
        }}
      >
        {children}
      </Box>
    </Box>
  );
}
