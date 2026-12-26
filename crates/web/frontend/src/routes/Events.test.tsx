import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { EventFilter } from "../lib/events";
import type { EventsPage, SeedlingEvent } from "../lib/types";
import { renderWithSession } from "../test/harness";
import Events from "./Events";

type ListParams = EventFilter & { before?: number; limit: number };

const at = (secs: number) => new Date(Date.UTC(2026, 6, 9, 10, 0, secs)).toISOString();
const event = (id: number, members: Partial<SeedlingEvent> = {}): SeedlingEvent => ({
  type: "DeploymentRestarted",
  event_id: id,
  timestamp: at(id),
  app: "shop",
  deployment: `d${id}`,
  ...members,
});
const opened: SeedlingEvent = {
  type: "WebSessionStarted",
  timestamp: at(30),
  session_id: "w1",
  safety_mode: "read",
};

const filters = {
  apps: ["blog", "shop"],
  actors: [
    { kind: "oi_key", id: "abc", display: "Rig" },
    { kind: "tailscale", id: "x@example.com", display: null },
  ],
};

function renderEvents(
  list: (params: ListParams) => EventsPage | { ok: false; error: { code: string; message: string } },
  events: SeedlingEvent[] = [],
) {
  const answer = vi.fn((params: unknown) => list(params as ListParams));
  const rendered = renderWithSession(<Events />, {
    fixtures: { "/events/list": answer, "/events/filters": filters },
    events,
  });
  const asked = () => answer.mock.calls.map(([params]) => params as ListParams);
  return { ...rendered, asked };
}

const details = () =>
  screen
    .getAllByRole("row")
    .slice(1)
    .map((row) => within(row).getAllByRole("cell").at(3)?.textContent ?? row.textContent);

/** A drawn row's height, and the height of what the page scrolls in. */
const ROW = 33;
const VIEW = 20 * ROW;

// spec: UI#events-page
describe("Events", () => {
  // The page lays nothing out under test, so the rows and what they scroll in
  // are given the sizes the table draws by.
  beforeEach(() => {
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(VIEW);
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(ROW);
  });
  afterEach(() => vi.restoreAllMocks());

  it("lists the history with each event's time, type, app, details and actor", async () => {
    renderEvents(() => ({
      events: [
        event(2, { actor: { kind: "oi_key", id: "abc", display: "Rig" } }),
        event(1, { type: "CanopyUnenrolled", app: undefined }),
      ],
      more: false,
    }));
    const row = (await screen.findByText("d2 restarted")).closest("tr") as HTMLElement;
    expect(within(row).getByText(new Date(at(2)).toLocaleString())).toBeTruthy();
    expect(within(row).getByText("Deployment Restarted")).toBeTruthy();
    expect(within(row).getByRole("link", { name: "shop" }).getAttribute("href")).toBe("/apps/shop");
    expect(within(row).getByText("Rig")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Load older" })).toBeNull();
  });

  it("adds events as they arrive, none of them twice", async () => {
    const { deliver } = renderEvents(() => ({ events: [event(2), event(1)], more: false }), [event(2)]);
    await screen.findByText("d1 restarted");
    deliver(event(2));
    deliver(event(3));
    expect(details()).toEqual(["d3 restarted", "d2 restarted", "d1 restarted"]);
  });

  it("loads older events until there are no more", async () => {
    const { asked } = renderEvents(({ before }) =>
      before === undefined
        ? { events: [event(9), event(8)], more: true }
        : { events: [event(7)], more: false },
    );
    fireEvent.click(await screen.findByRole("button", { name: "Load older" }));
    await screen.findByText("d7 restarted");
    expect(asked().at(-1)?.before).toBe(8);
    expect(details()).toEqual(["d9 restarted", "d8 restarted", "d7 restarted"]);
    expect(screen.queryByRole("button", { name: "Load older" })).toBeNull();
  });

  it("draws only the rows near what is in view", async () => {
    const many = Array.from({ length: 1000 }, (_, i) => event(1000 - i));
    renderEvents(() => ({ events: many, more: false }));
    await screen.findByText("d1000 restarted");
    expect(screen.getAllByRole("row").length).toBeLessThan(50);
    expect(screen.queryByText("d1 restarted")).toBeNull();

    const scroller = document.scrollingElement ?? document.documentElement;
    Object.defineProperty(scroller, "scrollTop", { configurable: true, value: 1000 * ROW - VIEW });
    try {
      fireEvent.scroll(scroller);
      expect(await screen.findByText("d1 restarted")).toBeTruthy();
      expect(screen.queryByText("d1000 restarted")).toBeNull();
      expect(screen.getAllByRole("row").length).toBeLessThan(50);
    } finally {
      delete (scroller as { scrollTop?: number }).scrollTop;
    }
  });

  it("opens with every kind but Sessions", async () => {
    const { asked, deliver } = renderEvents(() => ({ events: [event(1)], more: false }), [opened]);
    await screen.findByText("d1 restarted");
    expect(asked()[0].types).toContain("EventsDropped");
    expect(asked()[0].types).not.toContain("ShellStarted");
    deliver(event(2, { type: "ShellStarted", name: "psql" }));
    expect(details()).toEqual(["d1 restarted"]);

    fireEvent.click(screen.getByRole("button", { name: "Sessions" }));
    expect(await screen.findByText("web session opened (read mode)")).toBeTruthy();
    await waitFor(() => expect(asked().at(-1)?.types).toBeUndefined());
  });

  it("narrows the history and the arriving events alike", async () => {
    const { asked, deliver } = renderEvents(({ app }) => ({
      events: app ? [] : [event(1)],
      more: false,
    }));
    await screen.findByText("d1 restarted");

    fireEvent.mouseDown(screen.getByRole("combobox", { name: "App" }));
    fireEvent.click(await screen.findByRole("option", { name: "blog" }));
    expect(await screen.findByText("No events.")).toBeTruthy();
    fireEvent.mouseDown(screen.getByRole("combobox", { name: "Operator" }));
    fireEvent.click(await screen.findByRole("option", { name: "x@example.com" }));
    fireEvent.change(screen.getByRole("searchbox", { name: "Search events" }), {
      target: { value: " D5 " },
    });
    fireEvent.click(screen.getByRole("button", { name: "Faults" }));
    await waitFor(() =>
      expect(asked().at(-1)).toMatchObject({
        app: "blog",
        actor: { kind: "tailscale", id: "x@example.com" },
        text: "D5",
      }),
    );
    expect(asked().at(-1)?.types).not.toContain("FaultFiled");
    await screen.findByText("No events.");

    const met = { app: "blog", actor: { kind: "tailscale", id: "x@example.com" } };
    deliver(event(4, met));
    deliver(event(5));
    expect(screen.queryByRole("table")).toBeNull();
    deliver(event(5, met));
    expect(details()).toEqual(["d5 restarted"]);
  });

  it("marks where events are missing", async () => {
    renderEvents(() => ({
      events: [event(9), { type: "EventsDropped", event_id: 8, timestamp: at(9), skipped: 3 }],
      more: false,
    }));
    expect(await screen.findByText("3 events missed")).toBeTruthy();
  });

  // spec: UI#event-feed
  it("reads the history afresh when the feed skips events", async () => {
    let recorded = [event(1)];
    const { deliver } = renderEvents(() => ({ events: recorded, more: false }));
    await screen.findByText("d1 restarted");
    recorded = [event(4), event(3), event(2), event(1)];
    deliver({ type: "EventsDropped", timestamp: at(3), skipped: 2 });
    expect(screen.getByText("2 events missed")).toBeTruthy();
    deliver(event(4));
    await screen.findByText("d2 restarted", {}, { timeout: 3000 });
    expect(details()).toEqual(["d4 restarted", "d3 restarted", "d2 restarted", "d1 restarted"]);
  });

  // spec: UI#event-feed
  it("lets a mended gap go rather than mark it again at the next one", async () => {
    let recorded = [event(1)];
    const { deliver } = renderEvents(() => ({ events: recorded, more: false }));
    await screen.findByText("d1 restarted");
    recorded = [event(3), event(2), event(1)];
    deliver({ type: "EventsDropped", timestamp: at(2), skipped: 1 });
    expect(screen.getAllByText(/missed/)).toHaveLength(1);
    deliver(event(3));
    await screen.findByText("d2 restarted", {}, { timeout: 3000 });
    await waitFor(() => expect(screen.queryByText(/missed/)).toBeNull());

    recorded = [event(5), event(4), event(3), event(2), event(1)];
    deliver({ type: "EventsDropped", timestamp: at(4), skipped: 2 });
    expect(screen.getAllByText(/missed/)).toHaveLength(1);
  });

  // spec: UI#events-page
  it("reads the history again after a read of it failed", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      let broken = true;
      renderEvents(() =>
        broken
          ? { ok: false, error: { code: "internal", message: "history broke" } }
          : { events: [event(1)], more: false },
      );
      await screen.findByText(/history broke/, {}, { timeout: 3000 });
      broken = false;
      await vi.advanceTimersByTimeAsync(5_000);
      await screen.findByText("d1 restarted", {}, { timeout: 3000 });
      expect(screen.queryByText(/history broke/)).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not report an unreadable history as an empty one", async () => {
    const { deliver } = renderEvents(() => ({
      ok: false,
      error: { code: "internal", message: "history broke" },
    }));
    expect(await screen.findByText(/history broke/)).toBeTruthy();
    expect(screen.queryByText("No events.")).toBeNull();
    deliver(event(5));
    expect(details()).toEqual(["d5 restarted"]);
  });
});
