import { describe, expect, it } from "vitest";
import {
  type EventList,
  LIVE_ROOM,
  type RecordedEvent,
  startList,
  updateList,
  withUnrecorded,
} from "./eventList";
import type { SeedlingEvent } from "./types";

const event = (id: number): RecordedEvent => ({
  type: "AppUpdated",
  event_id: id,
  timestamp: new Date(id * 1000).toISOString(),
});
const page = (ids: number[], more: boolean) => ({ events: ids.map(event), more });
const ids = (list: EventList) => list.events.map((ev) => ev.event_id);

// spec: EVT#event-history
// spec: UI#events-page
describe("event list", () => {
  it("joins the history to what the feed delivered, listing no event twice", () => {
    let list = startList([event(12), event(11)]);
    list = updateList(list, { type: "arrived", event: event(13) });
    list = updateList(list, { type: "newest", page: page([12, 11, 10], true) });
    expect(ids(list)).toEqual([13, 12, 11, 10]);
    expect(list.more).toBe(true);
    list = updateList(list, { type: "older", before: 10, page: page([9, 8], false) });
    expect(ids(list)).toEqual([13, 12, 11, 10, 9, 8]);
    expect(list.more).toBe(false);
  });

  it("drops what the feed delivered from before the history's page, which may be broken", () => {
    let list = startList([event(12), event(3)]);
    list = updateList(list, { type: "newest", page: page([12, 11, 10], true) });
    expect(ids(list)).toEqual([12, 11, 10]);
    expect(list.more).toBe(true);
  });

  it("keeps the older events held when the page read after a break reaches them", () => {
    let list = updateList(startList([]), { type: "newest", page: page([5, 4], true) });
    list = updateList(list, { type: "older", before: 4, page: page([3, 2], false) });
    list = updateList(list, { type: "broken" });
    list = updateList(list, { type: "arrived", event: event(9) });
    list = updateList(list, { type: "newest", page: page([9, 8, 7, 6, 5], true) });
    expect(ids(list)).toEqual([9, 8, 7, 6, 5, 4, 3, 2]);
    expect(list.more).toBe(false);
    expect(list.brokenAfter).toBeNull();
  });

  it("drops the older events held when events are still missing after a break", () => {
    let list = updateList(startList([]), { type: "newest", page: page([5, 4], false) });
    list = updateList(list, { type: "broken" });
    list = updateList(list, { type: "arrived", event: event(20) });
    // A second break does not move where the first one was.
    list = updateList(list, { type: "broken" });
    list = updateList(list, { type: "newest", page: page([20, 19, 18], true) });
    expect(ids(list)).toEqual([20, 19, 18]);
    expect(list.more).toBe(true);
  });

  it("ignores an older page that no longer joins the list's end", () => {
    const list = updateList(startList([]), { type: "newest", page: page([20, 19], true) });
    expect(updateList(list, { type: "older", before: 4, page: page([3], false) })).toBe(list);
  });

  it("lets go of the oldest as events arrive, and can load them again", () => {
    let list = updateList(startList([]), { type: "newest", page: page([1], false) });
    for (let id = 2; id <= LIVE_ROOM + 1; id++) {
      list = updateList(list, { type: "arrived", event: event(id) });
    }
    expect(list.events).toHaveLength(LIVE_ROOM);
    expect(list.events.at(-1)?.event_id).toBe(2);
    expect(list.more).toBe(true);
  });

  it("puts an arriving event in its place, and one it holds already over the old", () => {
    let list = updateList(startList([]), { type: "newest", page: page([10, 8], false) });
    list = updateList(list, { type: "arrived", event: event(9) });
    expect(ids(list)).toEqual([10, 9, 8]);
    list = updateList(list, { type: "arrived", event: { ...event(9), app: "alpha" } });
    expect(ids(list)).toEqual([10, 9, 8]);
    expect(list.events[1].app).toBe("alpha");
  });

  it("makes room for the events loaded and no more, so arrivals stay bounded", () => {
    let list = updateList(startList([]), { type: "newest", page: page([10], true) });
    expect(list.room).toBe(LIVE_ROOM);
    list = updateList(list, { type: "older", before: 10, page: page([9, 8], true) });
    expect(list.room).toBe(LIVE_ROOM + 2);
    list = updateList(list, { type: "older", before: 8, page: page([7], false) });
    expect(list.room).toBe(LIVE_ROOM + 3);
  });

  it("puts events the history does not hold in by time, once the list reaches them", () => {
    const own = (id: number): SeedlingEvent => ({
      type: "WebSessionStarted",
      session_id: `s${id}`,
      timestamp: new Date(id * 1000).toISOString(),
    });
    const list = updateList(startList([]), { type: "newest", page: page([10, 8], true) });
    const shown = (l: EventList) =>
      withUnrecorded(l, [own(11), own(9), own(4)]).map((ev) => ev.event_id ?? ev.session_id);
    expect(shown(list)).toEqual(["s11", 10, "s9", 8]);
    expect(shown({ ...list, more: false })).toEqual(["s11", 10, "s9", 8, "s4"]);
    expect(shown({ ...list, events: [], more: false })).toEqual(["s11", "s9", "s4"]);
  });
});
