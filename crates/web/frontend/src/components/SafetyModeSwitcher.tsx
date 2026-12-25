import ExpandLessIcon from "@mui/icons-material/ExpandLess";
import LockIcon from "@mui/icons-material/Lock";
import ShieldIcon from "@mui/icons-material/Shield";
import WarningIcon from "@mui/icons-material/Warning";
import {
  Box,
  Button,
  ButtonBase,
  Chip,
  Dialog,
  DialogActions,
  DialogContent,
  DialogContentText,
  DialogTitle,
  ListItemIcon,
  ListItemText,
  Menu,
  MenuItem,
  Tooltip,
} from "@mui/material";
import { useEffect, useState, type MouseEvent } from "react";
import {
  ELEVATION_DURATION_MS,
  safetyStripeBackground,
  useSafetyMode,
  type SafetyMode,
  type SafetyTier,
} from "./SafetyModeProvider";

export interface PeerElevation {
  /** Highest tier any other web session is currently in, or null if all
   *  peers are read-only. */
  tier: SafetyTier | null;
  writeCount: number;
  dangerousCount: number;
}

const MODE_LABEL: Record<SafetyMode, string> = {
  read: "Read-only",
  write: "Write",
  dangerous: "Dangerous",
};

const MODE_TOOLTIP: Record<SafetyMode, string> = {
  read: "Mutating actions are disabled",
  write: "Routine mutations are enabled, destructive actions are not",
  dangerous: "All actions are enabled, destructive ones included",
};

const ELEVATION_MINUTES = Math.round(ELEVATION_DURATION_MS / 60_000);

function ModeIcon({ mode }: { mode: SafetyMode }) {
  if (mode === "read") return <LockIcon fontSize="small" />;
  if (mode === "write") return <ShieldIcon fontSize="small" />;
  return <WarningIcon fontSize="small" />;
}

function paletteOf(tier: SafetyTier): "warning" | "error" {
  return tier === "write" ? "warning" : "error";
}

const peerFlag = (tier: SafetyTier) =>
  `Another web session is in ${MODE_LABEL[tier].toLowerCase()} mode`;

function formatRemaining(ms: number): string {
  if (ms <= 0) return "0s";
  const totalSeconds = Math.ceil(ms / 1000);
  if (totalSeconds <= 59) return `${totalSeconds}s`;
  return `${Math.round(ms / 60_000)}m`;
}

function useRemaining(until: number | null): number | null {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (until === null) return;
    const id = window.setInterval(() => setNow(Date.now()), 1_000);
    return () => window.clearInterval(id);
  }, [until]);
  return until === null ? null : Math.max(0, until - now);
}

/** The console's safety mode and the control that changes it: a band across the
 *  foot of the sidebar, or part of the narrow screen's bar. */
// spec: UI#guarded-controls
export function SafetyModeSwitcher({
  peerElevation,
  placement = "sidebar",
}: {
  peerElevation?: PeerElevation;
  placement?: "sidebar" | "bar";
}) {
  const inBar = placement === "bar";
  const { mode, setMode, elevatedUntil } = useSafetyMode();
  const remaining = useRemaining(elevatedUntil);
  const [anchorEl, setAnchorEl] = useState<HTMLElement | null>(null);
  const [pendingDangerous, setPendingDangerous] = useState(false);

  // spec: UI#guarded-controls
  // The control is flagged in the colour of the highest tier any other web
  // session is in, whatever this console's own mode.
  const peerTier = peerElevation?.tier ?? null;
  const peerCountAt = (tier: SafetyTier): number =>
    tier === "dangerous"
      ? (peerElevation?.dangerousCount ?? 0)
      : (peerElevation?.writeCount ?? 0);

  const openMenu = (e: MouseEvent<HTMLElement>) => setAnchorEl(e.currentTarget);
  const closeMenu = () => setAnchorEl(null);

  const pick = (next: SafetyMode) => {
    closeMenu();
    if (next === "dangerous" && mode !== "dangerous") {
      setPendingDangerous(true);
      return;
    }
    setMode(next);
  };

  const confirmDangerous = () => {
    setPendingDangerous(false);
    setMode("dangerous");
  };

  const remainingText = remaining !== null ? formatRemaining(remaining) : null;
  const label =
    remainingText !== null && mode !== "read"
      ? `${MODE_LABEL[mode]} · ${remainingText}`
      : MODE_LABEL[mode];
  const tooltip =
    peerTier !== null && inBar
      ? `${MODE_TOOLTIP[mode]}. ${peerFlag(peerTier)}.`
      : `${MODE_TOOLTIP[mode]}.`;

  return (
    <>
      {peerTier !== null && !inBar && (
        <Box sx={{ px: 3, pt: 1, pb: 1.5 }}>
          <Tooltip title={peerFlag(peerTier)}>
            <Chip
              data-testid="peer-mode-flag"
              data-peer-mode={peerTier}
              icon={<ModeIcon mode={peerTier} />}
              label={`Others: ${MODE_LABEL[peerTier]}`}
              size="small"
              color={paletteOf(peerTier)}
              variant="outlined"
              sx={{ fontFamily: "monospace" }}
            />
          </Tooltip>
        </Box>
      )}
      <Tooltip title={tooltip} placement={inBar ? "bottom" : "right"}>
        <ButtonBase
          onClick={openMenu}
          aria-haspopup="menu"
          aria-expanded={!!anchorEl}
          data-testid="safety-mode"
          data-mode={mode}
          data-peer-mode={peerTier ?? undefined}
          sx={(theme) => ({
            display: "flex",
            justifyContent: "flex-start",
            alignItems: "center",
            gap: 1,
            flexShrink: 0,
            fontFamily: "monospace",
            fontSize: "0.875rem",
            borderColor: "divider",
            borderStyle: "solid",
            ...(inBar
              ? { height: "100%", px: 1.5, borderWidth: "0 0 0 1px" }
              : {
                  width: "100%",
                  minHeight: 48,
                  pl: 3,
                  pr: 2,
                  borderWidth: "1px 0 0 0",
                }),
            ...(peerTier !== null && {
              outline: `2px solid ${theme.palette[paletteOf(peerTier)].light}`,
              outlineOffset: -2,
            }),
            ...(mode === "read"
              ? { color: "text.secondary", "&:hover": { bgcolor: "action.hover" } }
              : {
                  color: "common.white",
                  borderColor: `${paletteOf(mode)}.main`,
                  bgcolor: `${paletteOf(mode)}.main`,
                  // Stronger than the options' stripes, to read against the fill.
                  backgroundImage: safetyStripeBackground(theme, mode, {
                    stripeAlpha: 0.5,
                    gapAlpha: 0,
                  }),
                }),
          })}
        >
          <ModeIcon mode={mode} />
          {label}
          {!inBar && (
            <ExpandLessIcon
              sx={{
                fontSize: 20,
                ml: "auto",
                transform: anchorEl ? "rotate(180deg)" : "none",
              }}
            />
          )}
        </ButtonBase>
      </Tooltip>
      <Menu
        anchorEl={anchorEl}
        open={!!anchorEl}
        onClose={closeMenu}
        anchorOrigin={{ vertical: inBar ? "bottom" : "top", horizontal: "left" }}
        transformOrigin={{ vertical: inBar ? "top" : "bottom", horizontal: "left" }}
        marginThreshold={0}
        slotProps={{
          list: { disablePadding: true },
          paper: {
            square: true,
            sx: inBar ? {} : { width: anchorEl?.offsetWidth, maxWidth: "none" },
          },
        }}
      >
        {(["read", "write", "dangerous"] as const).map((m) => {
          // spec: UI#guarded-controls
          const peers = m === "read" ? 0 : peerCountAt(m);
          const secondary = [
            m === "read"
              ? MODE_TOOLTIP.read
              : m === mode && remainingText !== null
                ? `Reverts in ${remainingText}`
                : `Reverts after ${ELEVATION_MINUTES} min`,
            peers > 0 && `${peers} other operator${peers === 1 ? "" : "s"} already here`,
          ].filter(Boolean);
          return (
            <MenuItem
              key={m}
              selected={m === mode}
              onClick={() => pick(m)}
              sx={(theme) => ({
                alignItems: "flex-start",
                py: 1,
                pl: 3,
                pr: 2,
                whiteSpace: "normal",
                ...(m !== "read" && {
                  backgroundImage: safetyStripeBackground(theme, m),
                  filter: "grayscale(0.8)",
                  transition: theme.transitions.create("filter", {
                    duration: theme.transitions.duration.shortest,
                  }),
                  "&:hover, &.Mui-selected, &.Mui-selected:hover": {
                    filter: "grayscale(0)",
                  },
                }),
              })}
            >
              <ListItemIcon sx={{ mt: 0.5, "&&&": { minWidth: 32 } }}>
                <ModeIcon mode={m} />
              </ListItemIcon>
              <ListItemText sx={{ my: 0 }} primary={MODE_LABEL[m]} secondary={secondary.join(". ")} />
            </MenuItem>
          );
        })}
      </Menu>
      <Dialog open={pendingDangerous} onClose={() => setPendingDangerous(false)} maxWidth="xs">
        <DialogTitle>Enable Dangerous mode?</DialogTitle>
        <DialogContent>
          <DialogContentText>
            Dangerous mode unlocks destructive actions such as deleting apps, volumes
            and keys, and terminating other users' sessions. These actions are
            irreversible or affect other operators — use with care. Dangerous mode
            auto-reverts to read-only after {ELEVATION_MINUTES} minutes.
          </DialogContentText>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setPendingDangerous(false)}>Cancel</Button>
          <Button onClick={confirmDangerous} color="error" variant="contained">
            Enable Dangerous mode
          </Button>
        </DialogActions>
      </Dialog>
    </>
  );
}
