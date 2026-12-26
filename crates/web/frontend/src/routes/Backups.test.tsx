import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { afterEach, describe, expect, it, vi } from "vitest";
import { SafetyModeProvider } from "../components/SafetyModeProvider";
import { SessionContext } from "../components/SessionProvider";
import type {
  AppBackupStatus,
  BackupLastRun,
  BackupsStatus,
  BackupTypeStatus,
  CanopyStatus,
  SeedlingEvent,
} from "../lib/types";
import { makeFakeClient, renderWithSession } from "../test/harness";
import Backups from "./Backups";

const RUN = "3c1f0a52-9d8e-4b6a-8f41-7e2d5c6b9a10";

const enrolled: CanopyStatus = {
  state: "enrolled",
  server_id: "5f0c2a9e-7d41-4b8e-9a63-2c1e0f8b7d52",
  device_id: "0d9a3f2c-1b4e-4c8a-9e7f-6a5b4c3d2e1f",
  api_url: "https://canopy.example.invalid",
  enrolled_at: "2026-11-30T09:42:00Z",
  last_contact: "2026-11-30T10:58:00Z",
  last_reports: null,
  applications: [],
};

const notEnrolled: CanopyStatus = {
  ...enrolled,
  state: "not_enrolled",
  server_id: null,
  device_id: null,
  api_url: null,
  enrolled_at: null,
  last_contact: null,
};

const idle = (type: string, extra: Partial<BackupTypeStatus> = {}): BackupTypeStatus => ({
  type,
  running: null,
  last_run: null,
  last_success: null,
  retry_after: null,
  change_pending: type === "seedling-config" ? false : null,
  staging: type === "seedling-logs" ? { oldest_entry: null, bytes: 0, error: null } : null,
  ...extra,
});

const idleApp = (
  app: string,
  type: string,
  extra: Partial<AppBackupStatus> = {},
): AppBackupStatus => ({
  app,
  type,
  running: null,
  last_run: null,
  last_success: null,
  retry_after: null,
  ...extra,
});

const success: BackupLastRun = {
  run_id: RUN,
  started_at: "2026-11-30T10:00:00Z",
  ended_at: "2026-11-30T10:02:00Z",
  trigger: "change",
  outcome: "success",
  snapshot_id: "k8f3a91c2d7",
  snapshot_taken_at: "2026-11-30T10:00:05Z",
};

const quiet: BackupsStatus = {
  types: [idle("seedling-config"), idle("seedling-logs")],
  apps: [],
};

const section = (type: string) => screen.getByText(type).closest("div")!.parentElement!;

const backUpNow = async (type: string) =>
  (await within(await screen.findByText(type).then(() => section(type))).findByRole("button", {
    name: `Back up now: ${type}`,
  })) as HTMLButtonElement;

function callsTo(request: { mock: { calls: unknown[][] } }, method: string) {
  return request.mock.calls.filter(([m]) => m === method).length;
}

describe("Backups", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  // spec: UI#backups
  it.each([
    [null, null],
    [0.5, null],
    [1.2, "1 day out of date"],
    [3.9, "3 days out of date"],
  ])("marks the logs as out of date from a day's unsent entries (%s days)", async (days, badge) => {
    const oldest = days === null ? null : new Date(Date.now() - days * 24 * 3600 * 1000).toISOString();
    const status: BackupsStatus = {
      types: [
        idle("seedling-config"),
        idle("seedling-logs", { staging: { oldest_entry: oldest, bytes: 10, error: null } }),
      ],
      apps: [],
    };
    renderWithSession(<Backups />, {
      fixtures: { "/backups/status": status, "/canopy/status": enrolled },
    });
    await screen.findByText("seedling-logs");
    const logs = within(section("seedling-logs"));
    if (badge === null) {
      expect(logs.queryByText(/out of date/)).toBeNull();
    } else {
      expect(logs.getByText(badge)).toBeTruthy();
    }
  });

  // spec: UI#backups
  it("shows each type with its latest run, outcome, snapshot and when it was taken", async () => {
    const status: BackupsStatus = {
      types: [
        idle("seedling-config", { last_run: success, last_success: success.ended_at }),
        idle("seedling-logs", {
          last_run: {
            run_id: RUN,
            started_at: "2026-11-30T10:00:00Z",
            ended_at: "2026-11-30T10:01:00Z",
            trigger: "canopy",
            outcome: "failure",
            error: "kopia: connection reset",
          },
          retry_after: "2026-11-30T10:03:00Z",
        }),
      ],
      apps: [],
    };
    renderWithSession(<Backups />, {
      fixtures: { "/backups/status": status, "/canopy/status": enrolled },
    });
    await screen.findByText("seedling-config");

    const config = within(section("seedling-config"));
    expect(config.getByText("succeeded")).toBeTruthy();
    const latest = config.getByText("Latest run").closest("tr")!;
    expect(within(latest).getByText(new Date(success.ended_at).toLocaleString())).toBeTruthy();
    expect(config.getByText("k8f3a91c2d7")).toBeTruthy();

    const logs = within(section("seedling-logs"));
    expect(logs.getByText("failed")).toBeTruthy();
    expect(logs.getByText("kopia: connection reset")).toBeTruthy();
    expect(
      logs.getByText(`Not before ${new Date("2026-11-30T10:03:00Z").toLocaleString()}`),
    ).toBeTruthy();
  });

  // spec: UI#backups
  it("gives a skipped run's reason and says whether a configuration change is waiting", async () => {
    const status: BackupsStatus = {
      types: [
        idle("seedling-config", {
          change_pending: true,
          last_run: {
            ...success,
            outcome: "skipped",
            snapshot_id: undefined,
            snapshot_taken_at: undefined,
            error: "canopy answered 409: Machine has no group",
          },
        }),
        idle("seedling-logs"),
      ],
      apps: [],
    };
    renderWithSession(<Backups />, {
      fixtures: { "/backups/status": status, "/canopy/status": enrolled },
    });
    await screen.findByText("seedling-config");
    const config = within(section("seedling-config"));
    expect(config.getByText("skipped")).toBeTruthy();
    expect(config.getByText("Reason")).toBeTruthy();
    expect(config.getByText("canopy answered 409: Machine has no group")).toBeTruthy();
    expect(config.getByText("A change is waiting for a run")).toBeTruthy();
    expect(within(section("seedling-logs")).queryByText("Configuration")).toBeNull();
  });

  // spec: UI#backups
  it("shows what a run in progress has uploaded against what it expects", async () => {
    const status: BackupsStatus = {
      types: [
        idle("seedling-config"),
        idle("seedling-logs", {
          running: {
            run_id: RUN,
            started_at: "2026-11-30T10:00:00Z",
            trigger: "operator",
            progress: { bytes_uploaded: 12_500_000, bytes_estimated: 50_000_000 },
          },
        }),
      ],
      apps: [],
    };
    renderWithSession(<Backups />, {
      fixtures: { "/backups/status": status, "/canopy/status": enrolled },
    });
    await screen.findByText("running");
    const logs = within(section("seedling-logs"));
    expect(logs.getByText("12.5 MB of 50.0 MB")).toBeTruthy();
    expect(logs.getByText(/started by operator/)).toBeTruthy();
    expect(logs.getByRole("progressbar").getAttribute("aria-valuenow")).toBe("25");
    expect(logs.queryByRole("button", { name: /Back up/ })).toBeNull();
  });

  // spec: UI#backups
  it("says a run is waiting its turn, with no progress of it", async () => {
    const waiting = {
      run_id: RUN,
      started_at: "2026-11-30T10:00:00Z",
      trigger: "canopy" as const,
      waiting: true,
      progress: { bytes_uploaded: null, bytes_estimated: null },
    };
    renderWithSession(<Backups />, {
      fixtures: {
        "/backups/status": {
          types: [
            idle("seedling-config", { running: { ...waiting, waiting: false } }),
            idle("seedling-logs", { running: waiting }),
          ],
          apps: [],
        },
        "/canopy/status": enrolled,
      },
    });
    await screen.findByText("waiting");
    const logs = within(section("seedling-logs"));
    expect(logs.getByText("Waiting for another backup")).toBeTruthy();
    expect(logs.queryByText("running")).toBeNull();
    expect(logs.queryByText("Starting")).toBeNull();
    expect(logs.queryByRole("progressbar")).toBeNull();
    expect(logs.queryByRole("button", { name: /Back up/ })).toBeNull();

    const config = within(section("seedling-config"));
    expect(config.getByText("running")).toBeTruthy();
    expect(config.getByRole("progressbar")).toBeTruthy();
  });

  // spec: UI#backups
  it.each([
    [{ type: "media", instance: "clinic" }, "Waiting for clinic / media"],
    [{ type: "seedling-config", instance: null }, "Waiting for seedling-config"],
    [null, "Waiting for another backup"],
    [undefined, "Waiting for another backup"],
  ])("names the backup a waiting run waits for (%j)", async (waiting_for, text) => {
    renderWithSession(<Backups />, {
      fixtures: {
        "/backups/status": {
          types: [
            idle("seedling-logs", {
              running: {
                run_id: RUN,
                started_at: "2026-11-30T10:00:00Z",
                trigger: "canopy",
                waiting: true,
                waiting_for,
                progress: { bytes_uploaded: null, bytes_estimated: null },
              },
            }),
          ],
          apps: [],
        },
        "/canopy/status": enrolled,
      },
    });
    expect(await screen.findByText(text)).toBeTruthy();
    const logs = within(section("seedling-logs"));
    expect(logs.getByText("Waiting")).toBeTruthy();
    expect(logs.queryByText("Running")).toBeNull();
  });

  // spec: UI#backups
  it("says so when a run has measured nothing yet", async () => {
    const status: BackupsStatus = {
      types: [
        idle("seedling-config", {
          running: {
            run_id: RUN,
            started_at: "2026-11-30T10:00:00Z",
            trigger: "change",
            progress: { bytes_uploaded: null, bytes_estimated: null },
          },
        }),
        idle("seedling-logs"),
      ],
      apps: [],
    };
    renderWithSession(<Backups />, {
      fixtures: { "/backups/status": status, "/canopy/status": enrolled },
    });
    expect(await screen.findByText("Starting")).toBeTruthy();
  });

  // spec: UI#backups
  it("follows a run starting and ending without a reload", async () => {
    let status: BackupsStatus = quiet;
    const { client, request } = makeFakeClient({
      "/backups/status": () => status,
      "/canopy/status": enrolled,
    });
    const ev = (type: string, id: string): SeedlingEvent => ({
      type,
      timestamp: "2026-11-30T10:00:00Z",
      id,
    });
    const ui = (events: SeedlingEvent[]) => (
      <MemoryRouter>
        <SafetyModeProvider>
          <SessionContext.Provider
            value={
              {
                session: { token: "t", actor: {}, client, wt: {} },
                events,
              } as unknown as React.ContextType<typeof SessionContext>
            }
          >
            <Backups />
          </SessionContext.Provider>
        </SafetyModeProvider>
      </MemoryRouter>
    );
    const view = render(ui([]));
    await screen.findByText("seedling-logs");
    expect(screen.queryByText("running")).toBeNull();

    // Started from the CLI.
    status = {
      types: [
        idle("seedling-config"),
        idle("seedling-logs", {
          running: {
            run_id: RUN,
            started_at: "2026-11-30T10:00:00Z",
            trigger: "operator",
            progress: { bytes_uploaded: null, bytes_estimated: null },
          },
        }),
      ],
      apps: [],
    };
    view.rerender(ui([ev("BackupStarted", "e1")]));
    expect(await screen.findByText("running")).toBeTruthy();

    status = {
      types: [
        idle("seedling-config"),
        idle("seedling-logs", { last_run: success, last_success: success.ended_at }),
      ],
      apps: [],
    };
    view.rerender(ui([ev("BackupEnded", "e2"), ev("BackupStarted", "e1")]));
    await waitFor(() => expect(screen.queryByText("running")).toBeNull());
    await waitFor(() => expect(screen.getByText("succeeded")).toBeTruthy());
    expect(callsTo(request, "/backups/status")).toBeGreaterThanOrEqual(3);
  });

  // spec: UI#backups
  it("reads the status again while a run is in progress, so its upload advances", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let uploaded = 1_000_000;
    const running = () => ({
      types: [
        idle("seedling-config"),
        idle("seedling-logs", {
          running: {
            run_id: RUN,
            started_at: "2026-11-30T10:00:00Z",
            trigger: "canopy" as const,
            progress: { bytes_uploaded: uploaded, bytes_estimated: 10_000_000 },
          },
        }),
      ],
      apps: [],
    });
    renderWithSession(<Backups />, {
      fixtures: { "/backups/status": () => running(), "/canopy/status": enrolled },
    });
    expect(await screen.findByText("1.0 MB of 10.0 MB")).toBeTruthy();
    uploaded = 4_000_000;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5200);
    });
    expect(await screen.findByText("4.0 MB of 10.0 MB")).toBeTruthy();
  });

  // spec: UI#backups
  it.each([
    ["read", true],
    ["write", false],
    ["dangerous", false],
  ] as const)(
    "in %s mode, backing up now is disabled: %s",
    async (safetyMode, disabled) => {
      renderWithSession(<Backups />, {
        safetyMode,
        fixtures: { "/backups/status": quiet, "/canopy/status": enrolled },
      });
      for (const type of ["seedling-config", "seedling-logs"]) {
        expect((await backUpNow(type)).disabled).toBe(disabled);
      }
    },
  );

  // spec: UI#backups
  it("runs the type the operator picks, and reads the status again", async () => {
    const { request } = renderWithSession(<Backups />, {
      safetyMode: "write",
      fixtures: {
        "/backups/status": quiet,
        "/canopy/status": enrolled,
        "/backups/run": { run_id: RUN },
      },
    });
    const button = await backUpNow("seedling-logs");
    const before = callsTo(request, "/backups/status");
    fireEvent.click(button);
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual(["/backups/run", { type: "seedling-logs" }]),
    );
    expect(callsTo(request, "/backups/run")).toBe(1);
    await waitFor(() => expect(callsTo(request, "/backups/status")).toBeGreaterThan(before));
  });

  // spec: UI#backups
  it("shows each app backup by its app and type, and runs the one picked", async () => {
    const { request } = renderWithSession(<Backups />, {
      safetyMode: "write",
      fixtures: {
        "/backups/status": {
          types: quiet.types,
          apps: [
            idleApp("clinic", "media", { last_run: success, last_success: success.ended_at }),
            idleApp("lab", "media"),
          ],
        },
        "/canopy/status": enrolled,
        "/backups/run": { run_id: RUN },
      },
    });
    await screen.findByText("clinic / media");
    const clinic = within(section("clinic / media"));
    expect(clinic.getByText("succeeded")).toBeTruthy();
    expect(clinic.queryByText("Configuration")).toBeNull();
    expect(within(section("lab / media")).getByText("None yet")).toBeTruthy();

    fireEvent.click(await backUpNow("lab / media"));
    await waitFor(() =>
      expect(request.mock.calls).toContainEqual(["/backups/run", { type: "media", app: "lab" }]),
    );
    expect(callsTo(request, "/backups/run")).toBe(1);
  });

  // spec: UI#backups
  it("names each panel's button and progress bar after its backup", async () => {
    renderWithSession(<Backups />, {
      safetyMode: "write",
      fixtures: {
        "/backups/status": {
          types: quiet.types,
          apps: [
            idleApp("clinic", "media"),
            idleApp("lab", "media"),
            idleApp("ward", "media", {
              running: {
                run_id: RUN,
                started_at: "2026-11-30T10:00:00Z",
                trigger: "canopy",
                progress: { bytes_uploaded: 1_000_000, bytes_estimated: 10_000_000 },
              },
            }),
          ],
        },
        "/canopy/status": enrolled,
      },
    });
    for (const title of ["clinic / media", "lab / media"]) {
      const button = await screen.findByRole("button", { name: `Back up now: ${title}` });
      expect(button.textContent).toBe("Back up now");
    }
    const bar = screen.getByRole("progressbar", { name: "Upload progress: ward / media" });
    expect(bar.getAttribute("aria-valuetext")).toBe("1.0 MB of 10.0 MB");
  });

  // spec: UI#backups
  it("follows the upload of an app backup's run", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let uploaded = 1_000_000;
    renderWithSession(<Backups />, {
      safetyMode: "write",
      fixtures: {
        "/backups/status": () => ({
          types: quiet.types,
          apps: [
            idleApp("clinic", "media", {
              running: {
                run_id: RUN,
                started_at: "2026-11-30T10:00:00Z",
                trigger: "canopy",
                progress: { bytes_uploaded: uploaded, bytes_estimated: 10_000_000 },
              },
            }),
          ],
        }),
        "/canopy/status": enrolled,
      },
    });
    expect(await screen.findByText("1.0 MB of 10.0 MB")).toBeTruthy();
    expect(within(section("clinic / media")).queryByRole("button")).toBeNull();
    uploaded = 4_000_000;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5200);
    });
    expect(await screen.findByText("4.0 MB of 10.0 MB")).toBeTruthy();
  });

  // spec: UI#backups
  it("keeps focus on the panel of a run started, and announces it", async () => {
    let status: BackupsStatus = quiet;
    renderWithSession(<Backups />, {
      safetyMode: "write",
      fixtures: {
        "/backups/status": () => status,
        "/canopy/status": enrolled,
        "/backups/run": () => {
          status = {
            types: [
              idle("seedling-config"),
              idle("seedling-logs", {
                running: {
                  run_id: RUN,
                  started_at: "2026-11-30T10:00:00Z",
                  trigger: "operator",
                  progress: { bytes_uploaded: null, bytes_estimated: null },
                },
              }),
            ],
            apps: [],
          };
          return { run_id: RUN };
        },
      },
    });
    const button = await backUpNow("seedling-logs");
    const announced = screen.getByRole("status");
    expect(announced.getAttribute("aria-live")).toBe("polite");
    expect(announced.textContent).toBe("");
    button.focus();
    fireEvent.click(button);

    await screen.findByText("running");
    expect(announced.textContent).toBe("seedling-logs backup running");
    expect(document.activeElement).toBe(screen.getByRole("heading", { name: "seedling-logs" }));
  });

  const running = (waiting: boolean, uploaded: number | null = null) => ({
    run_id: RUN,
    started_at: "2026-11-30T10:00:00Z",
    trigger: "operator" as const,
    waiting,
    progress: { bytes_uploaded: uploaded, bytes_estimated: null },
  });
  const logsWith = (extra: Partial<BackupTypeStatus>): BackupsStatus => ({
    types: [idle("seedling-config"), idle("seedling-logs", extra)],
    apps: [],
  });

  // spec: UI#backups
  it.each([
    ["success", "succeeded"],
    ["failure", "failed"],
    ["skipped", "skipped"],
  ] as const)(
    "announces each change of a run started here, ending in %s",
    async (outcome, said) => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      let status: BackupsStatus = quiet;
      renderWithSession(<Backups />, {
        safetyMode: "write",
        fixtures: {
          "/backups/status": () => status,
          "/canopy/status": enrolled,
          "/backups/run": () => {
            status = logsWith({ running: running(true) });
            return { run_id: RUN };
          },
        },
      });
      const button = await backUpNow("seedling-logs");
      const announced = screen.getByRole("status");
      const heard: string[] = [];
      new MutationObserver(() => heard.push(announced.textContent!)).observe(announced, {
        childList: true,
        characterData: true,
        subtree: true,
      });
      const poll = () => act(() => vi.advanceTimersByTimeAsync(5200));
      fireEvent.click(button);
      await waitFor(() => expect(announced.textContent).toBe("seedling-logs backup waiting"));
      await poll();
      status = logsWith({ running: running(false, 1_000_000) });
      await poll();
      status = logsWith({ running: running(false, 2_000_000) });
      await poll();
      status = logsWith({ last_run: { ...success, outcome } });
      await poll();
      expect(heard).toEqual(
        ["waiting", "running", said].map((phase) => `seedling-logs backup ${phase}`),
      );
    },
  );

  // spec: UI#backups
  it("does not announce a run started elsewhere", async () => {
    renderWithSession(<Backups />, {
      fixtures: {
        "/backups/status": logsWith({ running: running(false) }),
        "/canopy/status": enrolled,
      },
    });
    await screen.findByText("running");
    expect(screen.getByRole("status").textContent).toBe("");
  });

  // spec: UI#backups
  it.each([true, false])(
    "moves focus to the heading only from a button a run elsewhere removes (focused: %s)",
    async (focused) => {
      let status: BackupsStatus = quiet;
      renderWithSession(<Backups />, {
        safetyMode: "write",
        fixtures: { "/backups/status": () => status, "/canopy/status": enrolled },
      });
      const button = await backUpNow("seedling-logs");
      const other = await backUpNow("seedling-config");
      (focused ? button : other).focus();
      status = logsWith({ running: running(false) });
      fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
      await screen.findByText("running");
      expect(document.activeElement).toBe(
        focused ? screen.getByRole("heading", { name: "seedling-logs" }) : other,
      );
    },
  );

  // spec: UI#backups
  it("moves focus to the heading from a button that unenrolment removes", async () => {
    let registration = enrolled;
    renderWithSession(<Backups />, {
      safetyMode: "write",
      fixtures: { "/backups/status": quiet, "/canopy/status": () => registration },
    });
    const button = await backUpNow("seedling-logs");
    button.focus();
    registration = notEnrolled;
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await screen.findByText(/not enrolled in Canopy/);
    expect(button.isConnected).toBe(false);
    expect(document.activeElement).toBe(screen.getByRole("heading", { name: "seedling-logs" }));
  });

  // spec: UI#backups
  it("leaves Refresh usable and a lasting error in place while it polls", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let failing = false;
    let answer: (() => void) | null = null;
    const { client, request } = renderWithSession(<Backups />, {
      fixtures: {
        "/backups/status": {
          types: [
            idle("seedling-config"),
            idle("seedling-logs", {
              running: {
                run_id: RUN,
                started_at: "2026-11-30T10:00:00Z",
                trigger: "canopy",
                progress: { bytes_uploaded: null, bytes_estimated: null },
              },
            }),
          ],
          apps: [],
        },
        "/canopy/status": enrolled,
      },
    });
    await screen.findByText("running");
    const answered = request.getMockImplementation()!;
    vi.mocked(client.request).mockImplementation(async (method, params) => {
      if (method !== "/backups/status") return answered(method, params);
      if (failing) await new Promise<void>((resolve) => (answer = resolve));
      failing = true;
      return { ok: false, error: { code: "internal", message: "cannot read the backups" } };
    });
    const refresh = () => screen.getByRole("button", { name: "Refresh" }) as HTMLButtonElement;

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5200);
    });
    const alert = screen.getByRole("alert");
    expect(refresh().disabled).toBe(false);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(answer).not.toBeNull();
    expect(refresh().disabled).toBe(false);
    expect(screen.getByRole("alert")).toBe(alert);
    await act(async () => answer!());
    expect(screen.getByRole("alert")).toBe(alert);
  });

  // spec: UI#backups
  it("shows the types of a daemon whose answer has no app backups", async () => {
    renderWithSession(<Backups />, {
      fixtures: { "/backups/status": { types: quiet.types }, "/canopy/status": enrolled },
    });
    expect(await screen.findByText("seedling-logs")).toBeTruthy();
  });

  // spec: UI#backups
  it("shows why a run was refused", async () => {
    renderWithSession(<Backups />, {
      safetyMode: "write",
      fixtures: {
        "/backups/status": quiet,
        "/canopy/status": enrolled,
        "/backups/run": {
          ok: false,
          error: { code: "operation_in_progress", message: "a backup of seedling-logs is already running" },
        },
      },
    });
    fireEvent.click(await backUpNow("seedling-logs"));
    expect(await screen.findByText(/already running/)).toBeTruthy();
  });

  // spec: UI#backups
  it("says the host is not enrolled and links to Canopy, offering no backup", async () => {
    renderWithSession(<Backups />, {
      safetyMode: "write",
      fixtures: { "/backups/status": quiet, "/canopy/status": notEnrolled },
    });
    expect(await screen.findByText(/not enrolled in Canopy/)).toBeTruthy();
    expect(screen.getByRole("link", { name: "Open Canopy" }).getAttribute("href")).toBe("/canopy");
    expect(screen.getAllByText(/^seedling-/)).toHaveLength(2);
    expect(screen.queryByRole("button", { name: /Back up/ })).toBeNull();
  });

  // spec: UI#backups
  it("shows the error when the status cannot be read, not an empty list", async () => {
    renderWithSession(<Backups />, {
      fixtures: {
        "/backups/status": {
          ok: false,
          error: { code: "internal", message: "cannot read the backups" },
        },
        "/canopy/status": enrolled,
      },
    });
    expect(await screen.findByText(/cannot read the backups/)).toBeTruthy();
    expect(screen.queryByText("seedling-config")).toBeNull();
    expect(screen.queryByText("None yet")).toBeNull();
  });
});
