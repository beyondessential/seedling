import ExpandMoreIcon from "@mui/icons-material/ExpandMore";
import MenuIcon from "@mui/icons-material/Menu";
import PeopleAltIcon from "@mui/icons-material/PeopleAlt";
import {
  Badge,
  Box,
  ButtonBase,
  Chip,
  Drawer,
  IconButton,
  Tooltip,
  Typography,
  alpha,
  useMediaQuery,
  useTheme,
  type Theme,
} from "@mui/material";
import { useEffect, useState } from "react";
import { Link, useLocation } from "react-router-dom";
import { useNavStatus, type NavStatus } from "../hooks/useNavStatus";
import { locate, NAVIGATION, type NavPage, type NavSection } from "../lib/navigation";
import { SafetyModeSwitcher } from "./SafetyModeSwitcher";
import { useSessionContext } from "./SessionProvider";

const WIDTH = 240;
const DRAWER_WIDTH = 256;

const chrome = (theme: Theme) =>
  theme.palette.mode === "dark" ? theme.palette.grey[900] : theme.palette.grey[100];

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

interface Count {
  value: number;
  color: "error" | "warning";
  title: string;
}

/** What to show beside a page, where there is anything to. */
// spec: UI#navigation
function pageCount(page: NavPage, status: NavStatus): Count | null {
  if (page.path === "/faults" && status.faults > 0) {
    return {
      value: status.faults,
      color: "error",
      title: plural(status.faults, "active fault"),
    };
  }
  if (page.path === "/volumes" && status.heldVolumes > 0) {
    return {
      value: status.heldVolumes,
      color: "warning",
      title: `${plural(status.heldVolumes, "held volume")} pending review`,
    };
  }
  return null;
}

function CountBadge({ count }: { count: Count }) {
  return (
    <Box
      component="span"
      title={count.title}
      sx={{
        minWidth: 20,
        height: 20,
        px: 0.75,
        borderRadius: "10px",
        ml: "auto",
        fontSize: "0.75rem",
        lineHeight: "20px",
        fontWeight: 500,
        letterSpacing: 0,
        textAlign: "center",
        color: `${count.color}.contrastText`,
        bgcolor: `${count.color}.main`,
      }}
    >
      {count.value}
    </Box>
  );
}

function PageLink({
  page,
  current,
  status,
  onNavigate,
}: {
  page: NavPage;
  current: boolean;
  status: NavStatus;
  onNavigate?: () => void;
}) {
  const count = pageCount(page, status);
  return (
    <ButtonBase
      component={Link}
      to={page.path}
      onClick={onNavigate}
      aria-current={current ? "page" : undefined}
      sx={{
        display: "flex",
        justifyContent: "flex-start",
        width: "100%",
        mt: 0.25,
        py: 0.5,
        pl: 2,
        pr: 1,
        borderRadius: 1,
        typography: "body2",
        "&:hover": { bgcolor: "action.hover" },
        ...(current && {
          color: "primary.main",
          fontWeight: 500,
          bgcolor: (theme: Theme) =>
            alpha(theme.palette.primary.main, theme.palette.action.selectedOpacity),
        }),
      }}
    >
      {page.name}
      {count && <CountBadge count={count} />}
    </ButtonBase>
  );
}

function Section({
  section,
  current,
  status,
  open,
  onToggle,
  onNavigate,
}: {
  section: NavSection;
  /** The page the operator is on, where it is one of this section's. */
  current: NavPage | null;
  status: NavStatus;
  open: boolean;
  onToggle: () => void;
  onNavigate?: () => void;
}) {
  const id = `nav-${section.name.toLowerCase()}`;
  const counts = section.pages.map((p) => pageCount(p, status)).filter((c) => c !== null);
  return (
    <div>
      <ButtonBase
        onClick={onToggle}
        aria-expanded={open}
        aria-controls={id}
        data-current={current ? "true" : undefined}
        sx={{
          display: "flex",
          justifyContent: "flex-start",
          width: "100%",
          minHeight: 36,
          py: 0.75,
          pl: 2,
          pr: 1,
          borderRadius: 1,
          typography: "body1",
          fontWeight: 500,
          color: current ? "text.primary" : "text.secondary",
          "&:hover": { bgcolor: "action.hover" },
        }}
      >
        {section.name}
        {!open && counts.map((count) => <CountBadge key={count.title} count={count} />)}
        <ExpandMoreIcon
          sx={{
            fontSize: 20,
            color: "action.active",
            ml: !open && counts.length > 0 ? 0.5 : "auto",
            transform: open ? "rotate(180deg)" : "none",
          }}
        />
      </ButtonBase>
      {open && (
        <Box id={id} sx={{ pl: 1.5, mt: 0.25, mb: 1 }}>
          {section.pages.map((page) => (
            <PageLink
              key={page.path}
              page={page}
              current={page === current}
              status={status}
              onNavigate={onNavigate}
            />
          ))}
        </Box>
      )}
    </div>
  );
}

function Brand({ onNavigate }: { onNavigate?: () => void }) {
  return (
    <Typography
      variant="h6"
      component={Link}
      to="/"
      onClick={onNavigate}
      sx={{
        display: "flex",
        alignItems: "center",
        gap: 1,
        mr: "auto",
        fontWeight: 700,
        letterSpacing: "-0.5px",
        color: "primary.main",
        textDecoration: "none",
      }}
    >
      <Box component="span" aria-hidden sx={{ fontSize: "1.2rem", lineHeight: 1, fontWeight: 400 }}>
        🌱
      </Box>
      Seedling
    </Typography>
  );
}

// spec: UI#connected-clients
// spec: UI#guarded-controls
function SessionsButton({
  status,
  current,
  onNavigate,
}: {
  status: NavStatus;
  current: boolean;
  onNavigate?: () => void;
}) {
  const { webSessions, peerElevation } = status;
  const peers = [
    peerElevation.dangerousCount > 0 && `${peerElevation.dangerousCount} in dangerous mode`,
    peerElevation.writeCount > 0 && `${peerElevation.writeCount} in write mode`,
  ].filter(Boolean);
  const title =
    webSessions === 0
      ? "Open web sessions"
      : [plural(webSessions, "open web session"), peers.join(", ")].filter(Boolean).join(" · ");
  const tier = peerElevation.tier;
  return (
    <Tooltip title={title}>
      <IconButton
        size="small"
        component={Link}
        to="/keys"
        onClick={onNavigate}
        aria-label={title}
        sx={{ color: current ? "primary.main" : "action.active" }}
      >
        <Badge
          badgeContent={webSessions}
          color={tier === "dangerous" ? "error" : tier === "write" ? "warning" : "primary"}
          sx={{
            "& .MuiBadge-badge": {
              fontSize: "0.6rem",
              minWidth: 14,
              height: 14,
              padding: "0 3px",
            },
          }}
        >
          <PeopleAltIcon sx={{ fontSize: 20 }} />
        </Badge>
      </IconButton>
    </Tooltip>
  );
}

function Notes({ status }: { status: NavStatus }) {
  const { reconnecting } = useSessionContext();
  if (status.failed.length === 0 && !reconnecting) return null;
  return (
    <Box
      sx={{
        display: "flex",
        flexDirection: "column",
        alignItems: "flex-start",
        gap: 1,
        px: 3,
        pt: 1,
        pb: 1.5,
      }}
    >
      {status.failed.length > 0 && (
        <Tooltip
          title={status.failed.map((e) => `${e.method}: ${e.message}`).join("\n")}
          slotProps={{ tooltip: { sx: { whiteSpace: "pre-line" } } }}
        >
          <Chip
            label="counts unavailable"
            size="small"
            color="warning"
            sx={{ fontFamily: "monospace" }}
          />
        </Tooltip>
      )}
      {reconnecting && (
        <Chip
          label="Reconnecting…"
          size="small"
          color="warning"
          sx={{ fontFamily: "monospace" }}
        />
      )}
    </Box>
  );
}

function SidebarContent({
  status,
  onNavigate,
}: {
  status: NavStatus;
  onNavigate?: () => void;
}) {
  const { pathname } = useLocation();
  const here = locate(pathname);
  const section = here?.section.name;

  // spec: UI#navigation
  // The section the operator is in is open unless they have closed it since
  // arriving in it; any other is closed unless they have opened it.
  const [chosen, setChosen] = useState<Record<string, boolean>>({});
  const [arrivedIn, setArrivedIn] = useState(section);
  if (section !== arrivedIn) {
    setArrivedIn(section);
    if (section !== undefined) setChosen(({ [section]: _, ...others }) => others);
  }

  return (
    <>
      <Box sx={{ pt: 1.5, pr: 1, pb: 1, pl: 3 }}>
        <Box sx={{ display: "flex", alignItems: "center", height: 32 }}>
          <Brand onNavigate={onNavigate} />
          <SessionsButton
            status={status}
            current={here?.page.path === "/keys"}
            onNavigate={onNavigate}
          />
        </Box>
        {status.hostname && (
          <Typography
            variant="body2"
            noWrap
            title={status.hostname}
            sx={{ fontFamily: "monospace", color: "text.secondary", pr: 2 }}
          >
            {status.hostname}
          </Typography>
        )}
      </Box>
      <Box
        component="nav"
        aria-label="Main"
        sx={{ flex: 1, minHeight: 0, overflowY: "auto", p: 1 }}
      >
        {NAVIGATION.map((s) => {
          const open = chosen[s.name] ?? s.name === section;
          return (
            <Section
              key={s.name}
              section={s}
              current={s.name === section ? (here?.page ?? null) : null}
              status={status}
              open={open}
              onToggle={() => setChosen((prev) => ({ ...prev, [s.name]: !open }))}
              onNavigate={onNavigate}
            />
          );
        })}
      </Box>
      <Notes status={status} />
      <SafetyModeSwitcher peerElevation={status.peerElevation} placement="sidebar" />
    </>
  );
}

// spec: UI#navigation
export function Sidebar() {
  const status = useNavStatus();
  const { hostname } = status;
  // An operator with several consoles open tells one from another by its tab.
  useEffect(() => {
    document.title = hostname ? `${hostname} · Seedling` : "Seedling";
  }, [hostname]);

  const narrow = useMediaQuery(useTheme().breakpoints.down("md"));
  const [drawerOpen, setDrawerOpen] = useState(false);
  const closeDrawer = () => setDrawerOpen(false);

  if (!narrow) {
    return (
      <Box
        component="aside"
        sx={{
          width: WIDTH,
          flexShrink: 0,
          display: "flex",
          flexDirection: "column",
          bgcolor: chrome,
          borderRight: 1,
          borderColor: "divider",
        }}
      >
        <SidebarContent status={status} />
      </Box>
    );
  }

  const faultsUnread = status.failed.some((e) => e.method === "/faults/list");
  return (
    <>
      <Box
        component="header"
        sx={{
          display: "flex",
          alignItems: "center",
          flexShrink: 0,
          height: 48,
          bgcolor: chrome,
          borderBottom: 1,
          borderColor: "divider",
        }}
      >
        <IconButton
          size="small"
          aria-label="Open navigation"
          onClick={() => setDrawerOpen(true)}
          sx={{ ml: 1, mr: 0.5 }}
        >
          <MenuIcon />
        </IconButton>
        <Brand />
        {(status.faults > 0 || faultsUnread) && (
          <Typography
            variant="body2"
            component={Link}
            to="/faults"
            sx={{
              display: "flex",
              gap: 1,
              mr: 1.5,
              fontWeight: 500,
              color: "text.secondary",
              textDecoration: "none",
            }}
          >
            Faults
            {faultsUnread ? (
              <Box component="span" title="Fault count unavailable" sx={{ color: "warning.main" }}>
                ?
              </Box>
            ) : (
              <CountBadge
                count={{
                  value: status.faults,
                  color: "error",
                  title: plural(status.faults, "active fault"),
                }}
              />
            )}
          </Typography>
        )}
        <SafetyModeSwitcher peerElevation={status.peerElevation} placement="bar" />
      </Box>
      <Drawer
        open={drawerOpen}
        onClose={closeDrawer}
        slotProps={{
          paper: { sx: { width: DRAWER_WIDTH, bgcolor: chrome, backgroundImage: "none" } },
        }}
      >
        <SidebarContent status={status} onNavigate={closeDrawer} />
      </Drawer>
    </>
  );
}
