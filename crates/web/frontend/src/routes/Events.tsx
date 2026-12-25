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
import { memo, useCallback, useContext, useEffect, useMemo, useState } from "react";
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

/** A row of the table, which stays as it is while later events arrive: the
 *  table holds every event loaded, and an arrival changes none of them. */
const Row = memo(function Row({ ev }: { ev: SeedlingEvent }) {
  const time = (
    <TableCell sx={{ color: "text.secondary", whiteSpace: "nowrap" }}>
      {new Date(ev.timestamp).toLocaleString()}
    </TableCell>
  );
  // spec: UI#events-page
  if (ev.type === GAP) {
    return (
      <TableRow sx={{ bgcolor: "action.hover" }}>
        {time}
        <TableCell colSpan={4} sx={{ color: "warning.main" }}>
          {eventSummary(ev)}
        </TableCell>
      </TableRow>
    );
  }
  return (
    <TableRow>
      {time}
      <TableCell>
        <Chip
          label={eventTitle(ev.type)}
          size="small"
          color={eventColor(ev.type, ev.outcome)}
          variant="outlined"
          sx={{ fontSize: "0.65rem", height: 18, "& .MuiChip-label": { px: 0.75 } }}
        />
      </TableCell>
      <TableCell sx={{ whiteSpace: "nowrap" }}>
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
          minWidth: 240,
          overflowWrap: "anywhere",
        }}
      >
        {eventSummary(ev)}
      </TableCell>
      <TableCell sx={{ color: "text.secondary" }}>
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

  return (
    <>
      {error && <OiErrorAlert error={error} />}
      {rows.length > 0 && (
        <TableContainer component={Paper} variant="outlined">
          <Table size="small">
            <TableHead>
              <TableRow>
                <TableCell>Time</TableCell>
                <TableCell>Event</TableCell>
                <TableCell>App</TableCell>
                <TableCell>Details</TableCell>
                <TableCell>By</TableCell>
              </TableRow>
            </TableHead>
            <TableBody>
              {rows.map((ev) => (
                <Row
                  key={ev.event_id ?? `${ev.type} ${ev.session_id} ${ev.timestamp}`}
                  ev={ev}
                />
              ))}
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
