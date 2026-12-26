import RefreshIcon from "@mui/icons-material/Refresh";
import {
  Alert,
  Box,
  Chip,
  CircularProgress,
  LinearProgress,
  Paper,
  Stack,
  Table,
  TableBody,
  TableCell,
  TableRow,
  Typography,
} from "@mui/material";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { IconActionButton, SolidActionButton } from "../components/ActionButton";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useEventRefresh } from "../hooks/useEventRefresh";
import { useOiQuery } from "../hooks/useOi";
import { useOiAction } from "../hooks/useOiAction";
import type {
  AppBackupStatus,
  BackupLastRun,
  BackupOutcome,
  BackupProgress,
  BackupRunning,
  BackupsStatus,
  BackupStaging,
  BackupTypeStatus,
  CanopyStatus,
  SeedlingEvent,
} from "../lib/types";

const BACKUP_EVENTS = new Set(["BackupStarted", "BackupEnded"]);
const CANOPY_EVENTS = new Set(["CanopyEnrolled", "CanopyUnenrolled"]);

/** How often the status is read again while a run is in progress, which has
 *  no event for how far its upload has got. */
const POLL_MS = 5000;

const OUTCOME_CHIPS: Record<
  BackupOutcome,
  { label: string; color: "success" | "error" | "default" }
> = {
  success: { label: "succeeded", color: "success" },
  failure: { label: "failed", color: "error" },
  skipped: { label: "skipped", color: "default" },
};

const tableSx = { "& tr:last-child td": { borderBottom: 0 } };
const keyCellSx = { width: 160 };
const monoSx = { fontFamily: "monospace" };
const srOnlySx = {
  position: "absolute",
  width: "1px",
  height: "1px",
  overflow: "hidden",
  clipPath: "inset(50%)",
  whiteSpace: "nowrap",
} as const;

function panelTitle(target: { type: string; app?: string }): string {
  return target.app === undefined ? target.type : `${target.app} / ${target.type}`;
}

function describeWaiting(ahead: BackupRunning["waiting_for"]): string {
  if (!ahead) return "Waiting for another backup";
  return `Waiting for ${panelTitle({ type: ahead.type, app: ahead.instance ?? undefined })}`;
}

function formatTime(at: string | null | undefined): string {
  return at ? new Date(at).toLocaleString() : "—";
}

function formatBytes(bytes: number): string {
  const units = ["B", "kB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return `${unit === 0 ? value : value.toFixed(1)} ${units[unit]}`;
}

function describeProgress({ bytes_uploaded, bytes_estimated }: BackupProgress): string {
  if (bytes_uploaded === null) return "Starting";
  if (bytes_estimated === null) return `${formatBytes(bytes_uploaded)} uploaded`;
  return `${formatBytes(bytes_uploaded)} of ${formatBytes(bytes_estimated)}`;
}

function progressFraction({ bytes_uploaded, bytes_estimated }: BackupProgress): number | null {
  if (bytes_uploaded === null || bytes_estimated === null || bytes_estimated <= 0) return null;
  return Math.min(100, (bytes_uploaded / bytes_estimated) * 100);
}

/** Where the run `runId` of a backup has got to, `null` where its status does
 *  not say. */
function runPhase(status: BackupTypeStatus | AppBackupStatus, runId: string): string | null {
  if (status.running?.run_id === runId) return status.running.waiting ? "waiting" : "running";
  if (status.last_run?.run_id === runId) return OUTCOME_CHIPS[status.last_run.outcome].label;
  return null;
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <TableRow>
      <TableCell sx={keyCellSx}>{label}</TableCell>
      <TableCell>{children}</TableCell>
    </TableRow>
  );
}

// spec: UI#backups
function LastRunRows({ run }: { run: BackupLastRun }) {
  return (
    <>
      <Row label="Latest run">
        <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
          <Chip size="small" {...OUTCOME_CHIPS[run.outcome]} />
          <span>{formatTime(run.ended_at)}</span>
        </Box>
      </Row>
      {run.outcome === "success" && run.snapshot_id && (
        <Row label="Snapshot">
          <span style={monoSx}>{run.snapshot_id}</span>
        </Row>
      )}
      {run.outcome === "success" && run.snapshot_taken_at && (
        <Row label="Taken">{formatTime(run.snapshot_taken_at)}</Row>
      )}
      {run.outcome !== "success" && run.error && (
        <Row label={run.outcome === "skipped" ? "Reason" : "Error"}>
          <span style={monoSx}>{run.error}</span>
        </Row>
      )}
    </>
  );
}

// spec: UI#backups
const DAY_MS = 24 * 60 * 60 * 1000;

// spec: UI#backups
/** How many whole days old the oldest staged journal entry is, from a day on. */
function daysOutOfDate(staging: BackupStaging | null, now: number): number | null {
  const oldest = staging?.oldest_entry;
  if (!oldest) return null;
  const days = Math.floor((now - new Date(oldest).getTime()) / DAY_MS);
  return days >= 1 ? days : null;
}

function BackupPanel({
  status,
  enrolled,
  starting,
  onRun,
}: {
  status: BackupTypeStatus | AppBackupStatus;
  enrolled: boolean;
  starting: boolean;
  onRun: () => void;
}) {
  const title = panelTitle(status);
  const heading = useRef<HTMLHeadingElement>(null);
  const running = status.running;
  const waiting = running?.waiting ?? false;
  const own = "app" in status ? null : status;
  const behind = daysOutOfDate(own?.staging ?? null, Date.now());
  const changePending = own?.change_pending ?? null;
  const buttonHadFocus = useRef(false);
  // The cleanup runs as the button is removed, while it can still say whether
  // it holds focus.
  const buttonHolder = useCallback((holder: HTMLSpanElement | null) => {
    if (!holder) return;
    return () => {
      buttonHadFocus.current = holder.contains(document.activeElement);
    };
  }, []);
  // A run started elsewhere or the host being unenrolled removes the button,
  // which would drop its focus to the document.
  useLayoutEffect(() => {
    if (buttonHadFocus.current) heading.current?.focus();
    buttonHadFocus.current = false;
  });
  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1, mb: 1 }}>
        <Typography
          ref={heading}
          tabIndex={-1}
          variant="subtitle1"
          sx={{ fontWeight: 600, ...monoSx }}
        >
          {title}
        </Typography>
        {running && <Chip size="small" color="primary" label={waiting ? "waiting" : "running"} />}
        {behind !== null && (
          <Chip
            size="small"
            color="warning"
            variant="outlined"
            label={behind === 1 ? "1 day out of date" : `${behind} days out of date`}
          />
        )}
        <Box sx={{ flexGrow: 1 }} />
        {enrolled && !running && (
          <span ref={buttonHolder}>
            <SolidActionButton
              safety="write"
              size="small"
              disabled={starting}
              onClick={() => {
                // The press disables this button and the run then removes it,
                // either of which would drop keyboard focus to the document.
                heading.current?.focus();
                onRun();
              }}
              aria-label={`Back up now: ${title}`}
            >
              Back up now
            </SolidActionButton>
          </span>
        )}
      </Box>
      <Paper variant="outlined" sx={{ p: 2 }}>
        <Table size="small" sx={tableSx}>
          <TableBody>
            {running && (
              <Row label={waiting ? "Waiting" : "Running"}>
                <Stack spacing={0.5}>
                  <span>
                    Since {formatTime(running.started_at)}, started by {running.trigger}
                  </span>
                  {waiting ? (
                    <span>{describeWaiting(running.waiting_for)}</span>
                  ) : (
                    <>
                      <span>{describeProgress(running.progress)}</span>
                      <LinearProgress
                        aria-label={`Upload progress: ${title}`}
                        aria-valuetext={describeProgress(running.progress)}
                        {...(progressFraction(running.progress) === null
                          ? { variant: "indeterminate" as const }
                          : {
                              variant: "determinate" as const,
                              value: progressFraction(running.progress)!,
                            })}
                      />
                    </>
                  )}
                </Stack>
              </Row>
            )}
            {status.last_run ? (
              <LastRunRows run={status.last_run} />
            ) : (
              <Row label="Latest run">{running ? "—" : "None yet"}</Row>
            )}
            <Row label="Last success">{formatTime(status.last_success)}</Row>
            {status.retry_after && (
              <Row label="Next attempt">{`Not before ${formatTime(status.retry_after)}`}</Row>
            )}
            {changePending !== null && (
              <Row label="Configuration">
                {changePending ? "A change is waiting for a run" : "Backed up"}
              </Row>
            )}
          </TableBody>
        </Table>
      </Paper>
    </Box>
  );
}

// spec: UI#backups
export default function Backups() {
  const { data, loading, error, refetch, refetchInBackground } = useOiQuery<BackupsStatus>(
    "/backups/status",
    {},
  );
  const canopy = useOiQuery<CanopyStatus>("/canopy/status", {});
  const { refetch: refetchCanopy, refetchInBackground: refetchCanopyInBackground } = canopy;

  const matchBackups = useCallback((ev: SeedlingEvent) => BACKUP_EVENTS.has(ev.type), []);
  const matchCanopy = useCallback((ev: SeedlingEvent) => CANOPY_EVENTS.has(ev.type), []);
  useEventRefresh(refetchInBackground, matchBackups);
  useEventRefresh(refetchCanopyInBackground, matchCanopy);

  const run = useOiAction();
  const [starting, setStarting] = useState(false);
  const [announcement, setAnnouncement] = useState("");
  // A daemon older than this console, mid-upgrade, answers without `apps`.
  const apps = data?.apps ?? [];

  // The runs started from this page that have not been heard to end, by the
  // title of their backup.
  const started = useRef(new Map<string, { runId: string; said: string | null }>());
  // spec: UI#backups
  useEffect(() => {
    if (!data) return;
    const news: string[] = [];
    for (const status of [...data.types, ...(data.apps ?? [])]) {
      const title = panelTitle(status);
      const mine = started.current.get(title);
      if (!mine) continue;
      const phase = runPhase(status, mine.runId);
      if (phase === null || phase === mine.said) continue;
      news.push(`${title} backup ${phase}`);
      mine.said = phase;
      if (status.running?.run_id !== mine.runId) started.current.delete(title);
    }
    if (news.length > 0) setAnnouncement(news.join(", "));
  }, [data]);

  // Progress has no event of its own, so a run in flight is polled for.
  const inFlight = !!data && [...data.types, ...apps].some((b) => b.running);
  useEffect(() => {
    if (!inFlight) return;
    const timer = setInterval(refetchInBackground, POLL_MS);
    return () => clearInterval(timer);
  }, [inFlight, refetchInBackground]);

  const startRun = async (target: { type: string; app?: string }) => {
    setStarting(true);
    // Emptied so that a second run of the same backup is announced again.
    setAnnouncement("");
    try {
      const result = (await run.execute("/backups/run", target)) as { run_id: string } | null;
      if (result !== null) {
        started.current.set(panelTitle(target), { runId: result.run_id, said: null });
        refetchInBackground();
      }
    } finally {
      setStarting(false);
    }
  };

  const enrolled = canopy.data?.state === "enrolled";
  const holdsUnreadable = canopy.data?.state === "unreadable";

  return (
    <Box sx={{ p: 3, maxWidth: 900, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Backups
        </Typography>
        <IconActionButton
          safety="read"
          tooltip="Refresh"
          onClick={() => {
            refetch();
            refetchCanopy();
          }}
          disabled={loading}
        >
          <RefreshIcon />
        </IconActionButton>
      </Box>

      <Box role="status" aria-live="polite" sx={srOnlySx}>
        {announcement}
      </Box>

      {error && <OiErrorAlert error={error} />}
      {canopy.error && <OiErrorAlert error={canopy.error} />}
      {run.error && <OiErrorAlert error={run.error} />}
      {loading && !data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}

      {canopy.data && !enrolled && (
        <Alert severity="info" sx={{ mb: 2 }}>
          {holdsUnreadable
            ? "This host holds a Canopy registration that cannot be read, so it cannot back up."
            : "This host is not enrolled in Canopy, which backups are taken through."}{" "}
          <Link to="/canopy">Open Canopy</Link>
        </Alert>
      )}

      {data && (
        <Stack spacing={4}>
          {data.types.map((t) => (
            <BackupPanel
              key={t.type}
              status={t}
              enrolled={enrolled}
              starting={starting}
              onRun={() => startRun({ type: t.type })}
            />
          ))}
          {apps.map((b) => (
            <BackupPanel
              key={`${b.app}/${b.type}`}
              status={b}
              enrolled={enrolled}
              starting={starting}
              onRun={() => startRun({ type: b.type, app: b.app })}
            />
          ))}
        </Stack>
      )}
    </Box>
  );
}
