import type { EventsPage, SeedlingEvent } from "./types";

/** The most events kept beyond those the operator loaded. */
export const LIVE_ROOM = 1000;

/** An event the daemon published, which the event history holds too. */
export type RecordedEvent = SeedlingEvent & { event_id: number };

export function isRecorded(ev: SeedlingEvent): ev is RecordedEvent {
  return ev.event_id !== undefined;
}

/** The newest events of the history, joined to those the feed delivers. */
export interface EventList {
  /** Newest first. */
  events: RecordedEvent[];
  /** Whether the history holds older events than these. */
  more: boolean;
  /** While events may be missing from the list, the newest one with none
   *  missing between it and the oldest. */
  brokenAfter: number | null;
  room: number;
}

export type EventListAction =
  | { type: "arrived"; event: RecordedEvent }
  | { type: "broken" }
  /** The history's newest events, read since the list was last broken. */
  | { type: "newest"; page: EventsPage }
  | { type: "older"; before: number; page: EventsPage };

function merge(held: RecordedEvent[], added: SeedlingEvent[]): RecordedEvent[] {
  const byId = new Map(held.map((ev) => [ev.event_id, ev]));
  for (const ev of added) if (isRecorded(ev)) byId.set(ev.event_id, ev);
  return [...byId.values()].sort((a, b) => b.event_id - a.event_id);
}

/** The held events with `ev` in its place among them, which for an event just
 *  delivered is the front. Merging a whole list for each arrival would sort
 *  every event held, however far back the operator has loaded. */
function inserted(held: RecordedEvent[], ev: RecordedEvent): RecordedEvent[] {
  const at = held.findIndex((h) => h.event_id <= ev.event_id);
  if (at < 0) return [...held, ev];
  const held_from = held.slice(held[at].event_id === ev.event_id ? at + 1 : at);
  return [...held.slice(0, at), ev, ...held_from];
}

/** A list of what the feed has delivered, before the history has been read. */
export function startList(delivered: SeedlingEvent[]): EventList {
  return { events: merge([], delivered), more: false, brokenAfter: 0, room: LIVE_ROOM };
}

export function updateList(list: EventList, action: EventListAction): EventList {
  switch (action.type) {
    case "arrived": {
      const events = inserted(list.events, action.event);
      return events.length > list.room
        ? { ...list, events: events.slice(0, list.room), more: true }
        : { ...list, events };
    }
    case "broken":
      return { ...list, brokenAfter: list.brokenAfter ?? list.events[0]?.event_id ?? 0 };
    case "newest": {
      const { page } = action;
      const events = merge(list.events, page.events);
      if (!page.more) return { ...list, events, more: false, brokenAfter: null };
      const oldest = page.events.at(-1)?.event_id ?? 0;
      if (list.brokenAfter === null || oldest <= list.brokenAfter) {
        return { ...list, events, brokenAfter: null };
      }
      // Some are still missing between this page and those held before the
      // break, which loading older events from here brings back.
      return {
        ...list,
        events: events.filter((ev) => ev.event_id >= oldest),
        more: true,
        brokenAfter: null,
      };
    }
    case "older": {
      if (list.events.at(-1)?.event_id !== action.before) return list;
      const events = merge(list.events, action.page.events);
      // Room for what was loaded, and no more than that: raising it by the
      // room for arrivals each time would hold every event ever loaded.
      return {
        ...list,
        events,
        more: action.page.more,
        room: list.room + action.page.events.length,
      };
    }
  }
}

/** The list with the events no history holds put in by their time. Those from
 *  before the list's oldest event are left out until it reaches them. */
export function withUnrecorded(list: EventList, unrecorded: SeedlingEvent[]): SeedlingEvent[] {
  const time = (ev: SeedlingEvent) => new Date(ev.timestamp).getTime();
  const oldest = list.events.at(-1);
  const from = list.more && oldest ? time(oldest) : -Infinity;
  // Each event's time is read once, and the rest are walked by their place:
  // this runs again for every event that arrives while the page is open.
  const rest = unrecorded
    .map((ev) => ({ ev, at: time(ev) }))
    .filter(({ at }) => at >= from)
    .sort((a, b) => b.at - a.at);
  const out: SeedlingEvent[] = [];
  let next = 0;
  for (const ev of list.events) {
    const at = time(ev);
    while (next < rest.length && rest[next].at >= at) out.push(rest[next++].ev);
    out.push(ev);
  }
  for (; next < rest.length; next++) out.push(rest[next].ev);
  return out;
}
