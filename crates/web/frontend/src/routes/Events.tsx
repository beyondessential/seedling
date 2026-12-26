import {
  Box,
  Button,
  Chip,
  CircularProgress,
  MenuItem,
  Paper,
  Select,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  TextField,
  ToggleButton,
  ToggleButtonGroup,
  Typography,
} from "@mui/material";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  memo,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Link } from "react-router-dom";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { SessionContext } from "../components/SessionProvider";
import { useEventHistory } from "../hooks/useEventHistory";
import { useOiQuery } from "../hooks/useOi";
import { isRecorded, withUnrecorded } from "../lib/eventList";
import {
  ALL_EVENT_KINDS,
  EVENT_KINDS,
  type EventFilter,
  type EventKind,
  eventColor,
  eventSummary,
  eventTitle,
  GAP,
  meetsFilter,
} from "../lib/events";
import type { EventFilters, SeedlingEvent } from "../lib/types";

const SEARCH_DELAY_MS = 300;
/** The most of the web interface's own events kept while the page is open. */
const UNRECORDED_ROOM = 1000;
/** A row's height before it is drawn and measured. */
const ROW_ESTIMATE = 33;
/** Rows drawn beyond each end of what is in view, so a scroll seldom shows a blank. */
const ROW_OVERSCAN = 10;
/** The columns' widths, held fixed so they do not shift as different rows are
 *  drawn. Details takes what is left. */
const COLUMN_WIDTHS = { time: 190, event: 220, app: 130, by: 130 };
const DETAILS_MIN_WIDTH = 240;
const clipped = { overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" } as const;
const wrapped = { overflowWrap: "anywhere" } as const;

function rowKey(ev: SeedlingEvent): string | number {
  return ev.event_id ?? `${ev.type} ${ev.session_id} ${ev.timestamp}`;
}

/** The element the page scrolls in: the nearest ancestor that scrolls, or the
 *  document's own. The search starts above `el`, which may scroll sideways
 *  alone but reads as scrolling both ways. */
function scrollParent(el: Element | null): Element | null {
  for (let at = el?.parentElement; at; at = at.parentElement) {
    if (/(auto|scroll|overlay)/.test(getComputedStyle(at).overflowY)) return at;
  }
  return el && (el.ownerDocument.scrollingElement ?? el.ownerDocument.documentElement);
}

/** How far down the page `el` is laid out, whatever is scrolled. */
function layoutTop(el: Element): number {
  let top = 0;
  for (let at = el instanceof HTMLElement ? el : null; at; ) {
    top += at.offsetTop;
    at = at.offsetParent instanceof HTMLElement ? at.offsetParent : null;
  }
  return top;
}

function useDebounced(value: string): string {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), SEARCH_DELAY_MS);
    return () => clearTimeout(timer);
  }, [value]);
  return settled;
}

/** The events the feed delivers that the event history does not hold: the web
 *  interface's own, and the feed's gaps. */
function useUnrecordedEvents(): [SeedlingEvent[], () => void] {
  const { events, onEvent } = useContext(SessionContext);
  const [unrecorded, setUnrecorded] = useState(() => events.filter((ev) => !isRecorded(ev)));
  useEffect(
    () =>
      onEvent((ev) => {
        if (!isRecorded(ev)) setUnrecorded((prev) => [ev, ...prev].slice(0, UNRECORDED_ROOM));
      }),
    [onEvent],
  );
  /** Let go of the gaps delivered, for a list that holds what they stood for. */
  const forgetGaps = useCallback(
    () =>
      setUnrecorded((prev) =>
        prev.some((ev) => ev.type === GAP) ? prev.filter((ev) => ev.type !== GAP) : prev,
      ),
    [],
  );
  return [unrecorded, forgetGaps];
}

function FilterSelect({
  label,
  all,
  value,
  onChange,
  onOpen,
  options,
}: {
  label: string;
  /** The option that narrows nothing. */
  all: string;
  value: string;
  onChange: (value: string) => void;
  onOpen: () => void;
  options: { value: string; label: string }[];
}) {
  return (
    <Select
      size="small"
      displayEmpty
      value={value}
      onChange={(e) => onChange(e.target.value)}
      onOpen={onOpen}
      slotProps={{ input: { "aria-label": label } }}
      sx={{ flex: { xs: "1 1 0", sm: "0 0 180px" }, minWidth: 0 }}
    >
      <MenuItem value="">{all}</MenuItem>
      {options.map((o) => (
        <MenuItem key={o.value} value={o.value}>
          {o.label}
        </MenuItem>
      ))}
    </Select>
  );
}

/** A row of the table, which stays as it is while the rows around it are drawn
 *  and dropped as the page scrolls. */
const Row = memo(function Row({
  ev,
  index,
  measure,
}: {
  ev: SeedlingEvent;
  /** Its place in the table, by which the measurement is matched to it. */
  index: number;
  measure: (node: Element | null) => void;
}) {
  const time = (
    <TableCell sx={{ color: "text.secondary", ...clipped }}>
      {new Date(ev.timestamp).toLocaleString()}
    </TableCell>
  );
  // spec: UI#events-page
  if (ev.type === GAP) {
    return (
      <TableRow ref={measure} data-index={index} sx={{ bgcolor: "action.hover" }}>
        {time}
        <TableCell colSpan={4} sx={{ color: "warning.main" }}>
          {eventSummary(ev)}
        </TableCell>
      </TableRow>
    );
  }
  return (
    <TableRow ref={measure} data-index={index}>
      {time}
      <TableCell sx={clipped}>
        <Chip
          label={eventTitle(ev.type)}
          size="small"
          color={eventColor(ev.type, ev.outcome)}
          variant="outlined"
          sx={{
            fontSize: "0.65rem",
            height: 18,
            maxWidth: "100%",
            "& .MuiChip-label": { px: 0.75 },
          }}
        />
      </TableCell>
      <TableCell sx={wrapped}>
        {ev.app && (
          <Box
            component={Link}
            to={`/apps/${ev.app}`}
            sx={{
              color: "inherit",
              textDecoration: "none",
              "&:hover": { textDecoration: "underline" },
            }}
          >
            {ev.app}
          </Box>
        )}
      </TableCell>
      <TableCell
        sx={{
          color: "text.secondary",
          fontFamily: "monospace",
          fontSize: "0.8rem",
          ...wrapped,
        }}
      >
        {eventSummary(ev)}
      </TableCell>
      <TableCell sx={{ color: "text.secondary", ...wrapped }}>
        {ev.actor?.display ?? ev.actor?.id ?? "—"}
      </TableCell>
    </TableRow>
  );
});

function EventTable({
  filter,
  unrecorded,
  forgetGaps,
}: {
  filter: EventFilter;
  unrecorded: SeedlingEvent[];
  forgetGaps: () => void;
}) {
  const { list, loading, error, loadOlder } = useEventHistory(filter);
  // Reading the history again mends a gap in the feed, but for the events the
  // history does not hold, which only a list of session events waits on.
  const mendable = !(filter.types?.includes("WebSessionStarted") ?? true);
  const whole = list.brokenAfter === null;
  useEffect(() => {
    // Let the mended gaps go, rather than show them again at the next gap.
    if (mendable && whole) forgetGaps();
  }, [mendable, whole, forgetGaps]);
  const rows = useMemo(() => {
    const unmended = !whole || !mendable;
    return withUnrecorded(
      list,
      unrecorded.filter((ev) => (ev.type === GAP ? unmended : meetsFilter(ev, filter))),
    );
  }, [list, whole, mendable, unrecorded, filter]);

  // The table draws only the rows near what is in view, since Load older can be
  // followed back through the whole history.
  const containerRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLTableSectionElement>(null);
  const [scrollMargin, setScrollMargin] = useState(0);
  const rowsVirtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollParent(containerRef.current),
    estimateSize: () => ROW_ESTIMATE,
    getItemKey: (index) => rowKey(rows[index]),
    overscan: ROW_OVERSCAN,
    scrollMargin,
  });
  useLayoutEffect(() => {
    // Where the first row sits in what scrolls, which moves with whatever is
    // drawn above the table.
    const body = bodyRef.current;
    const scroller = rowsVirtualizer.scrollElement;
    if (!body || !(scroller instanceof Element)) return;
    const next = layoutTop(body) - layoutTop(scroller);
    if (next !== scrollMargin) setScrollMargin(next);
  });
  const drawn = rowsVirtualizer.getVirtualItems();
  const before = drawn.length > 0 ? drawn[0].start - scrollMargin : 0;
  const after =
    drawn.length > 0
      ? rowsVirtualizer.getTotalSize() - (drawn[drawn.length - 1].end - scrollMargin)
      : 0;
  const spacer = (height: number) =>
    height > 0 && (
      <tr aria-hidden>
        <td colSpan={5} style={{ height, padding: 0, border: 0 }} />
      </tr>
    );

  return (
    <>
      {error && <OiErrorAlert error={error} />}
      {rows.length > 0 && (
        <TableContainer ref={containerRef} component={Paper} variant="outlined">
          <Table
            size="small"
            sx={{
              tableLayout: "fixed",
              minWidth:
                Object.values(COLUMN_WIDTHS).reduce((sum, width) => sum + width) +
                DETAILS_MIN_WIDTH,
            }}
          >
            <TableHead>
              <TableRow>
                <TableCell sx={{ width: COLUMN_WIDTHS.time }}>Time</TableCell>
                <TableCell sx={{ width: COLUMN_WIDTHS.event }}>Event</TableCell>
                <TableCell sx={{ width: COLUMN_WIDTHS.app }}>App</TableCell>
                <TableCell>Details</TableCell>
                <TableCell sx={{ width: COLUMN_WIDTHS.by }}>By</TableCell>
              </TableRow>
            </TableHead>
            <TableBody ref={bodyRef}>
              {spacer(before)}
              {drawn.map((item) => (
                <Row
                  key={item.key}
                  ev={rows[item.index]}
                  index={item.index}
                  measure={rowsVirtualizer.measureElement}
                />
              ))}
              {spacer(after)}
            </TableBody>
          </Table>
        </TableContainer>
      )}
      {rows.length === 0 && !loading && !error && (
        <Typography sx={{ color: "text.secondary" }}>No events.</Typography>
      )}
      <Box sx={{ display: "flex", justifyContent: "center", mt: 2 }}>
        {loading ? (
          <CircularProgress size={24} />
        ) : (
          list.more && (
            <Button size="small" onClick={loadOlder}>
              Load older
            </Button>
          )
        )}
      </Box>
    </>
  );
}

// spec: UI#events-page
export default function Events() {
  const [kinds, setKinds] = useState<EventKind[]>(() =>
    ALL_EVENT_KINDS.filter((kind) => kind !== "Sessions"),
  );
  const [search, setSearch] = useState("");
  const [app, setApp] = useState("");
  /** An actor's place in what `/events/filters` lists, by its kind and id. */
  const [actor, setActor] = useState("");
  const text = useDebounced(search.trim());
  const filters = useOiQuery<EventFilters>("/events/filters", {});
  const [unrecorded, forgetGaps] = useUnrecordedEvents();

  const filter = useMemo<EventFilter>(() => {
    const [kind, id] = actor ? (JSON.parse(actor) as [string, string]) : [];
    return {
      ...(kinds.length < ALL_EVENT_KINDS.length && {
        types: ALL_EVENT_KINDS.filter((k) => kinds.includes(k)).flatMap((k) => [...EVENT_KINDS[k]]),
      }),
      ...(app && { app }),
      ...(kind !== undefined && id !== undefined && { actor: { kind, id } }),
      ...(text && { text }),
    };
  }, [kinds, app, actor, text]);

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Typography variant="h5" sx={{ mb: 2 }}>
        Events
      </Typography>
      <ToggleButtonGroup
        size="small"
        value={kinds}
        onChange={(_, next: EventKind[]) => setKinds(next)}
        aria-label="Kinds of event"
        sx={{
          mb: 2,
          flexWrap: "wrap",
          // The group draws each button's left edge as its neighbour's right
          // one, which the first button of a wrapped line has not got.
          "& .MuiToggleButton-root": { borderLeftColor: { xs: "divider", md: undefined } },
        }}
      >
        {ALL_EVENT_KINDS.map((kind) => (
          <ToggleButton key={kind} value={kind} sx={{ px: 1.25 }}>
            {kind}
          </ToggleButton>
        ))}
      </ToggleButtonGroup>
      <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1, mb: 2 }}>
        <TextField
          size="small"
          type="search"
          placeholder="Search events"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          slotProps={{ htmlInput: { "aria-label": "Search events" } }}
          sx={{ flex: { xs: "1 1 100%", sm: "1 1 220px" } }}
        />
        <FilterSelect
          label="App"
          all="All apps"
          value={app}
          onChange={setApp}
          onOpen={filters.refetch}
          options={(filters.data?.apps ?? []).map((name) => ({ value: name, label: name }))}
        />
        <FilterSelect
          label="Operator"
          all="All operators"
          value={actor}
          onChange={setActor}
          onOpen={filters.refetch}
          options={(filters.data?.actors ?? []).map((a) => ({
            value: JSON.stringify([a.kind, a.id]),
            label: a.display ?? a.id,
          }))}
        />
      </Box>
      {filters.error && <OiErrorAlert error={filters.error} />}
      <EventTable
        key={JSON.stringify(filter)}
        filter={filter}
        unrecorded={unrecorded}
        forgetGaps={forgetGaps}
      />
    </Box>
  );
}
