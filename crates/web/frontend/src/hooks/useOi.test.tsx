// Probe-component tests for useOiQuery (cache + error mapping) and useOiAction.
//
// Rendered with a local SessionContext provider rather than renderWithSession
// because these tests need to mount successive probes against the *same*
// sessionStorage contents (the harness clears storage on every render).
import { act, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SessionContext } from "../components/SessionProvider";
import { makeFakeClient, type Fixture } from "../test/harness";
import type { Session } from "../lib/session";
import { invalidateOiQueryCache, useOiQuery } from "./useOi";
import { useOiAction } from "./useOiAction";

function renderProbe(ui: React.ReactElement, fixtures: Record<string, Fixture> = {}) {
  const { client, request } = makeFakeClient(fixtures);
  const session = {
    token: "test-token",
    actor: { kind: "test", id: "test" },
    client,
    wt: { close: () => undefined },
  } as unknown as Session;
  const ctx = { session, events: [] } as unknown as React.ContextType<
    typeof SessionContext
  >;
  const result = render(
    <SessionContext.Provider value={ctx}>{ui}</SessionContext.Provider>,
  );
  return { ...result, request };
}

function QueryProbe({ cacheMs, scope = "all" }: { cacheMs?: number; scope?: string }) {
  const { data, loading, error, refetch, refetchInBackground, cachedAt } = useOiQuery<unknown>(
    "/probe",
    { scope },
    cacheMs ? { cacheMs } : undefined,
  );
  return (
    <div>
      <span data-testid="loading">{String(loading)}</span>
      <span data-testid="data">{data === null ? "" : JSON.stringify(data)}</span>
      <span data-testid="error">{error?.message ?? ""}</span>
      <span data-testid="cached">{cachedAt === null ? "live" : "cached"}</span>
      <button onClick={refetch}>refetch</button>
      <button onClick={refetchInBackground}>poll</button>
    </div>
  );
}

describe("useOiQuery", () => {
  beforeEach(() => {
    sessionStorage.clear();
  });

  it("resolves data from a live fetch", async () => {
    const { request } = renderProbe(<QueryProbe />, { "/probe": { n: 1 } });
    expect(screen.getByTestId("loading").textContent).toBe("true");
    expect(await screen.findByText('{"n":1}')).toBeTruthy();
    expect(screen.getByTestId("loading").textContent).toBe("false");
    expect(screen.getByTestId("cached").textContent).toBe("live");
    expect(request).toHaveBeenCalledWith("/probe", { scope: "all" });
  });

  it("maps OI errors to a [code] message string", async () => {
    renderProbe(<QueryProbe />, {
      "/probe": { ok: false, error: { code: "denied", message: "no access" } },
    });
    expect(await screen.findByText("[denied] no access")).toBeTruthy();
    expect(screen.getByTestId("data").textContent).toBe("");
  });

  it("surfaces thrown transport errors as query errors", async () => {
    renderProbe(<QueryProbe />, {
      "/probe": () => {
        throw new Error("stream reset");
      },
    });
    expect(await screen.findByText("stream reset")).toBeTruthy();
  });

  it("caches responses in sessionStorage and serves them without a request", async () => {
    const first = renderProbe(<QueryProbe cacheMs={60_000} />, {
      "/probe": { n: 1 },
    });
    expect(await screen.findByText('{"n":1}')).toBeTruthy();
    const key = 'oiq:/probe:{"scope":"all"}';
    const stored = JSON.parse(sessionStorage.getItem(key)!) as {
      data: unknown;
      storedAt: number;
      expiresAt: number;
    };
    expect(stored.data).toEqual({ n: 1 });
    expect(stored.expiresAt).toBeGreaterThan(Date.now());
    first.unmount();

    // A fresh mount (new client) is served synchronously from the cache.
    const second = renderProbe(<QueryProbe cacheMs={60_000} />, {
      "/probe": { n: 2 },
    });
    expect(screen.getByTestId("data").textContent).toBe('{"n":1}');
    expect(screen.getByTestId("loading").textContent).toBe("false");
    expect(screen.getByTestId("cached").textContent).toBe("cached");
    expect(second.request).not.toHaveBeenCalled();
  });

  it("refetch bypasses the cache and replaces the stored entry", async () => {
    sessionStorage.setItem(
      'oiq:/probe:{"scope":"all"}',
      JSON.stringify({ data: { n: 1 }, storedAt: Date.now(), expiresAt: Date.now() + 60_000 }),
    );
    const { request } = renderProbe(<QueryProbe cacheMs={60_000} />, {
      "/probe": { n: 2 },
    });
    expect(screen.getByTestId("data").textContent).toBe('{"n":1}');
    expect(request).not.toHaveBeenCalled();

    fireEvent.click(screen.getByText("refetch"));
    expect(await screen.findByText('{"n":2}')).toBeTruthy();
    expect(screen.getByTestId("cached").textContent).toBe("live");
    expect(request).toHaveBeenCalledTimes(1);
    const stored = JSON.parse(
      sessionStorage.getItem('oiq:/probe:{"scope":"all"}')!,
    ) as { data: unknown };
    expect(stored.data).toEqual({ n: 2 });
  });

  it("ignores expired cache entries and fetches live", async () => {
    sessionStorage.setItem(
      'oiq:/probe:{"scope":"all"}',
      JSON.stringify({ data: { n: 1 }, storedAt: Date.now() - 120_000, expiresAt: Date.now() - 60_000 }),
    );
    const { request } = renderProbe(<QueryProbe cacheMs={60_000} />, {
      "/probe": { n: 2 },
    });
    expect(await screen.findByText('{"n":2}')).toBeTruthy();
    expect(request).toHaveBeenCalledTimes(1);
  });
});

const denied = (message: string) => ({ ok: false, error: { code: "denied", message } });

/** A request that stays unanswered until the test settles it. */
function deferred() {
  let answer!: (value: unknown) => void;
  const promise = new Promise<unknown>((resolve) => {
    answer = resolve;
  });
  return { promise, answer: (value: unknown) => act(async () => answer(value)) };
}

function renderAnswers() {
  const answers: ReturnType<typeof deferred>[] = [];
  const client = {
    request: vi.fn(() => {
      const next = deferred();
      answers.push(next);
      return next.promise;
    }),
  };
  const ctx = {
    session: { client },
    events: [],
  } as unknown as React.ContextType<typeof SessionContext>;
  const ui = (scope: string) => (
    <SessionContext.Provider value={ctx}>
      <QueryProbe scope={scope} />
    </SessionContext.Provider>
  );
  const view = render(ui("all"));
  const text = (id: string) => screen.getByTestId(id).textContent;
  return { answers, text, show: (scope: string) => view.rerender(ui(scope)) };
}

describe("useOiQuery reading again", () => {
  it("holds an error until the next result, then clears or replaces it", async () => {
    const { answers, text } = renderAnswers();
    await answers[0].answer(denied("no access"));
    expect(text("error")).toBe("[denied] no access");

    fireEvent.click(screen.getByText("refetch"));
    expect(text("loading")).toBe("true");
    expect(text("error")).toBe("[denied] no access");
    await answers[1].answer(denied("still no"));
    expect(text("error")).toBe("[denied] still no");

    fireEvent.click(screen.getByText("refetch"));
    await answers[2].answer({ ok: true, value: 1 });
    expect(text("error")).toBe("");
  });

  it("replaces a repeated error for a read asked for, and holds it for a background one", async () => {
    const { client, request } = makeFakeClient({ "/probe": denied("no access") });
    const held: unknown[] = [];
    function Probe() {
      const { error, refetch, refetchInBackground } = useOiQuery<unknown>("/probe", {});
      if (error && held.at(-1) !== error) held.push(error);
      return (
        <>
          <button onClick={refetch}>refetch</button>
          <button onClick={refetchInBackground}>poll</button>
        </>
      );
    }
    const ctx = {
      session: { client },
      events: [],
    } as unknown as React.ContextType<typeof SessionContext>;
    render(
      <SessionContext.Provider value={ctx}>
        <Probe />
      </SessionContext.Provider>,
    );
    await act(async () => undefined);
    expect(held).toHaveLength(1);

    await act(async () => fireEvent.click(screen.getByText("poll")));
    expect(request).toHaveBeenCalledTimes(2);
    expect(held).toHaveLength(1);

    await act(async () => fireEvent.click(screen.getByText("refetch")));
    expect(held).toHaveLength(2);
  });

  it("does not raise loading for a background read", async () => {
    const { answers, text } = renderAnswers();
    await answers[0].answer({ ok: true, value: 1 });

    fireEvent.click(screen.getByText("poll"));
    expect(answers).toHaveLength(2);
    expect(text("loading")).toBe("false");
    await answers[1].answer({ ok: true, value: 2 });
    expect(text("data")).toBe("2");
  });

  it("stays loading when a background read overtakes one asked for", async () => {
    const { answers, text } = renderAnswers();
    await answers[0].answer({ ok: true, value: 1 });

    fireEvent.click(screen.getByText("refetch"));
    fireEvent.click(screen.getByText("poll"));
    expect(text("loading")).toBe("true");
    await answers[2].answer({ ok: true, value: 3 });
    expect(text("loading")).toBe("false");
  });

  it("does not show one query's error as another's", async () => {
    const { answers, text, show } = renderAnswers();
    await answers[0].answer(denied("no access"));

    show("mine");
    expect(text("error")).toBe("");
    expect(text("loading")).toBe("true");
    show("all");
    expect(text("error")).toBe("");
  });
});

function ActionProbe() {
  const { execute, loading, error, clearError } = useOiAction();
  const [value, setValue] = useState("");
  return (
    <div>
      <span data-testid="loading">{String(loading)}</span>
      <span data-testid="value">{value}</span>
      <span data-testid="error">{error?.message ?? ""}</span>
      <button
        onClick={() => {
          void execute("/apps/restart", { app: "shop" }).then((v) => {
            if (v !== null) setValue(JSON.stringify(v));
          });
        }}
      >
        go
      </button>
      <button onClick={clearError}>clear</button>
    </div>
  );
}

describe("useOiAction", () => {
  it("executes the request and resolves the value", async () => {
    const { request } = renderProbe(<ActionProbe />, {
      "/apps/restart": { restart_id: "r-1" },
    });
    fireEvent.click(screen.getByText("go"));
    expect(await screen.findByText('{"restart_id":"r-1"}')).toBeTruthy();
    expect(screen.getByTestId("error").textContent).toBe("");
    expect(request).toHaveBeenCalledWith("/apps/restart", { app: "shop" });
  });

  it("maps OI errors, returns null, and clears via clearError", async () => {
    renderProbe(<ActionProbe />, {
      "/apps/restart": { ok: false, error: { code: "busy", message: "try later" } },
    });
    fireEvent.click(screen.getByText("go"));
    expect(await screen.findByText("[busy] try later")).toBeTruthy();
    expect(screen.getByTestId("value").textContent).toBe("");

    fireEvent.click(screen.getByText("clear"));
    expect(screen.getByTestId("error").textContent).toBe("");
  });
});

describe("invalidateOiQueryCache", () => {
  it("removes every entry for the method and nothing else", () => {
    sessionStorage.setItem("oiq:/apps/show:{\"app\":\"a\"}", "x");
    sessionStorage.setItem("oiq:/apps/show:{\"app\":\"b\"}", "y");
    sessionStorage.setItem("oiq:/apps/list:{}", "z");
    sessionStorage.setItem("unrelated", "w");

    invalidateOiQueryCache("/apps/show");

    expect(sessionStorage.getItem('oiq:/apps/show:{"app":"a"}')).toBeNull();
    expect(sessionStorage.getItem('oiq:/apps/show:{"app":"b"}')).toBeNull();
    expect(sessionStorage.getItem("oiq:/apps/list:{}")).toBe("z");
    expect(sessionStorage.getItem("unrelated")).toBe("w");
  });
});
