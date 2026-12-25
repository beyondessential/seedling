import { useCallback, useContext, useEffect, useReducer, useRef, useState } from "react";
import { SessionContext } from "../components/SessionProvider";
import { type EventList, isRecorded, startList, updateList } from "../lib/eventList";
import { type EventFilter, GAP, meetsFilter } from "../lib/events";
import type { EventsPage } from "../lib/types";
import type { OiQueryError } from "./useOi";

const METHOD = "/events/list";
const PAGE_SIZE = 100;
/** How long after a gap in the feed to read the history, by when the daemon
 *  has recorded the events the gap stands for. */
const GAP_DELAY_MS = 1000;
/** How long after a read of the history failed to try it again. */
const RETRY_MS = 5000;

export interface EventHistory {
  list: EventList;
  loading: boolean;
  error: OiQueryError | null;
  loadOlder: () => void;
}

// spec: UI#events-page
// spec: EVT#event-history
/** The recorded events that meet `filter`, from the event history and then
 *  from the feed. `filter` is read at mount: key the component on it. */
export function useEventHistory(filter: EventFilter): EventHistory {
  const { session, events, onEvent } = useContext(SessionContext);
  const client = session?.client;
  // The feed is subscribed to before the history is read, and what it has
  // delivered so far is taken in, so that no event falls between the two.
  const [list, dispatch] = useReducer(updateList, null, () =>
    startList(events.filter((ev) => meetsFilter(ev, filter))),
  );
  const [reading, setReading] = useState(0);
  const [error, setError] = useState<OiQueryError | null>(null);
  const [gaps, setGaps] = useState(0);
  const filterRef = useRef(filter);

  useEffect(
    () =>
      onEvent((ev) => {
        // spec: UI#event-feed
        if (ev.type === GAP) {
          dispatch({ type: "broken" });
          setGaps((n) => n + 1);
        } else if (isRecorded(ev) && meetsFilter(ev, filterRef.current)) {
          dispatch({ type: "arrived", event: ev });
        }
      }),
    [onEvent],
  );

  const read = useCallback(
    async (
      page: { before?: number },
      onPage: (page: EventsPage) => void,
      wanted: () => boolean,
    ): Promise<boolean> => {
      if (!client) return false;
      setReading((n) => n + 1);
      try {
        const params = { ...filterRef.current, ...page, limit: PAGE_SIZE };
        const result = await client.request(METHOD, params);
        if (!wanted()) return false;
        if (result.ok) {
          setError(null);
          onPage(result.value as EventsPage);
          return true;
        }
        setError({ method: METHOD, message: `[${result.error.code}] ${result.error.message}` });
        return false;
      } catch (e) {
        if (wanted()) setError({ method: METHOD, message: e instanceof Error ? e.message : String(e) });
        return false;
      } finally {
        setReading((n) => n - 1);
      }
    },
    [client],
  );

  const lastClient = useRef(client);
  useEffect(() => {
    // A new session has a new subscription, and events may have passed since
    // the last one ended.
    if (lastClient.current !== client) dispatch({ type: "broken" });
    lastClient.current = client;
    let current = true;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const start = () => {
      void read(
        {},
        (page) => dispatch({ type: "newest", page }),
        () => current,
      ).then((read) => {
        // Nothing else reads the history again, so a read that failed leaves
        // the page empty, or a gap unmended, until it is tried again.
        if (!read && current) retry = setTimeout(start, RETRY_MS);
      });
    };
    const timer = gaps > 0 ? setTimeout(start, GAP_DELAY_MS) : undefined;
    if (gaps === 0) start();
    return () => {
      current = false;
      clearTimeout(retry);
      clearTimeout(timer);
    };
  }, [client, gaps, read]);

  const before = list.events.at(-1)?.event_id;
  const loadOlder = useCallback(() => {
    if (before === undefined) return;
    void read(
      { before },
      (page) => dispatch({ type: "older", before, page }),
      () => true,
    );
  }, [before, read]);

  return { list, loading: reading > 0, error, loadOlder };
}
