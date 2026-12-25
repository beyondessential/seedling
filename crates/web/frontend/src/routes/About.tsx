import ExpandMoreIcon from "@mui/icons-material/ExpandMore";
import {
  Box,
  ButtonBase,
  CircularProgress,
  IconButton,
  Link,
  Paper,
  Table,
  TableBody,
  TableCell,
  TableContainer,
  TableHead,
  TableRow,
  TextField,
  Typography,
} from "@mui/material";
import { memo, type ReactNode, useDeferredValue, useMemo, useState } from "react";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { useOiQuery } from "../hooks/useOi";
import type {
  AboutResult,
  InfrastructureSoftware,
  LicensedPackage,
  PackageListing,
} from "../lib/types";

function ExternalLink({ href, children }: { href: string; children?: ReactNode }) {
  return (
    <Link href={href} target="_blank" rel="noreferrer">
      {children ?? href.replace(/^https?:\/\/(www\.)?/, "")}
    </Link>
  );
}

function Chevron({ open }: { open: boolean }) {
  return (
    <ExpandMoreIcon
      fontSize="small"
      sx={{
        color: "action.active",
        transition: "transform 150ms",
        transform: open ? "none" : "rotate(-90deg)",
      }}
    />
  );
}

function LicenceText({ children, divided }: { children: string; divided?: boolean }) {
  return (
    <Box
      component="pre"
      // Focusable so that the keyboard can scroll it.
      tabIndex={0}
      sx={{
        m: 0,
        maxHeight: 360,
        overflow: "auto",
        whiteSpace: "pre-wrap",
        overflowWrap: "anywhere",
        fontFamily: "monospace",
        fontSize: "0.75rem",
        lineHeight: 1.4,
        ...(divided && { mt: 1.5, pt: 1.5, borderTop: 1, borderColor: "divider" }),
      }}
    >
      {children}
    </Box>
  );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <TableRow sx={{ "&:last-child td": { borderBottom: 0 } }}>
      <TableCell sx={{ width: 140, color: "text.secondary" }}>{label}</TableCell>
      <TableCell>{children}</TableCell>
    </TableRow>
  );
}

// spec: LIC#seedlings-licence
function OwnLicence({ notice, licence }: { notice: string; licence: string }) {
  const [open, setOpen] = useState(false);
  return (
    <Paper variant="outlined" sx={{ p: 2 }}>
      {notice.split("\n\n").map((paragraph) => (
        <Typography key={paragraph} variant="body2" sx={{ mb: 1.5 }}>
          {paragraph}
        </Typography>
      ))}
      <ButtonBase
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        sx={{
          typography: "body2",
          gap: 0.5,
          ml: -0.75,
          pl: 0.25,
          pr: 0.75,
          borderRadius: 1,
          "&:hover": { bgcolor: "action.hover" },
          "&.Mui-focusVisible": { outline: "2px solid", outlineColor: "primary.main" },
        }}
      >
        <Chevron open={open} />
        GNU General Public License v3
      </ButtonBase>
      {open && <LicenceText divided>{licence}</LicenceText>}
    </Paper>
  );
}

// spec: LIC#infrastructure-software-credits
function Infrastructure({ software }: { software: InfrastructureSoftware[] }) {
  return (
    <TableContainer component={Paper} variant="outlined">
      <Table size="small" aria-label="Runs alongside Seedling" sx={{ tableLayout: "fixed" }}>
        <TableHead>
          <TableRow>
            <TableCell sx={{ width: "34%" }}>Software</TableCell>
            <TableCell sx={{ width: "20%" }}>Version</TableCell>
            <TableCell>Licence</TableCell>
          </TableRow>
        </TableHead>
        <TableBody>
          {software.map((s) => (
            <TableRow key={s.name} sx={{ "&:last-child td": { borderBottom: 0 } }}>
              <TableCell sx={{ overflowWrap: "anywhere" }}>
                <ExternalLink href={s.address}>{s.name}</ExternalLink>
              </TableCell>
              <TableCell sx={{ color: "text.secondary", overflowWrap: "anywhere" }}>
                {s.version ?? "Varies"}
              </TableCell>
              <TableCell>{s.licence}</TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

const PackageRows = memo(function PackageRows({
  entry,
  texts,
}: {
  entry: LicensedPackage;
  texts: string[];
}) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <TableRow
        hover
        onClick={() => setOpen((o) => !o)}
        sx={{ cursor: "pointer", ...(open && { "& td": { borderBottom: 0 } }) }}
      >
        <TableCell sx={{ fontFamily: "monospace", overflowWrap: "anywhere" }}>
          {entry.name}
        </TableCell>
        <TableCell sx={{ color: "text.secondary", overflowWrap: "anywhere" }}>
          {entry.version}
        </TableCell>
        <TableCell>{entry.licence}</TableCell>
        <TableCell align="right" sx={{ px: 0.5, py: 0 }}>
          {/* The click reaches the row, which is what toggles. */}
          <IconButton
            size="small"
            aria-label={`Licence texts of ${entry.name} ${entry.version}`}
            aria-expanded={open}
          >
            <Chevron open={open} />
          </IconButton>
        </TableCell>
      </TableRow>
      {open && (
        <TableRow>
          <TableCell colSpan={4} sx={{ pt: 0, pb: 2 }}>
            <Box sx={{ mb: 1 }}>
              <ExternalLink href={entry.address} />
            </Box>
            {entry.texts.map((text, i) => (
              <LicenceText key={text} divided={i > 0}>
                {texts[text]}
              </LicenceText>
            ))}
          </TableCell>
        </TableRow>
      )}
    </>
  );
});

// spec: UI#about
function Packages({ listing }: { listing: PackageListing }) {
  const [filter, setFilter] = useState("");
  const wanted = useDeferredValue(filter).trim().toLowerCase();
  const shown = useMemo(
    () =>
      listing.packages.filter(
        (p) => p.name.toLowerCase().includes(wanted) || p.licence.toLowerCase().includes(wanted),
      ),
    [listing, wanted],
  );
  return (
    <>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1, mb: 1 }}>
        <Typography variant="subtitle1" sx={{ fontWeight: 600, flexGrow: 1 }}>
          Third-party licences
        </Typography>
        <Typography variant="caption" sx={{ color: "text.secondary" }}>
          {shown.length} {shown.length === 1 ? "package" : "packages"}
        </Typography>
        <TextField
          size="small"
          type="search"
          placeholder="Name or licence"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          slotProps={{ htmlInput: { "aria-label": "Filter by name or licence" } }}
          sx={{ width: 220 }}
        />
      </Box>
      <TableContainer component={Paper} variant="outlined">
        <Table size="small" sx={{ tableLayout: "fixed" }}>
          <TableHead>
            <TableRow>
              <TableCell sx={{ width: "34%" }}>Package</TableCell>
              <TableCell sx={{ width: "20%" }}>Version</TableCell>
              <TableCell>Licence</TableCell>
              <TableCell sx={{ width: 40 }} />
            </TableRow>
          </TableHead>
          <TableBody>
            {shown.map((p) => (
              // The same name and version can be both a crate and an npm
              // package, which their addresses tell apart.
              <PackageRows
                key={`${p.name} ${p.version} ${p.address}`}
                entry={p}
                texts={listing.texts}
              />
            ))}
            {shown.length === 0 && (
              <TableRow>
                <TableCell colSpan={4} align="center" sx={{ py: 4, color: "text.secondary" }}>
                  No matching packages.
                </TableCell>
              </TableRow>
            )}
          </TableBody>
        </Table>
      </TableContainer>
    </>
  );
}

// spec: UI#about
export default function About() {
  const { data, loading, error } = useOiQuery<AboutResult>("/about", {});

  return (
    <Box sx={{ p: 3, maxWidth: 900, mx: "auto" }}>
      <Typography variant="h5" sx={{ mb: 2 }}>
        About
      </Typography>
      {error && <OiErrorAlert error={error} />}
      {loading && !data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}
      {data && (
        <>
          <TableContainer component={Paper} variant="outlined">
            <Table size="small">
              <TableBody>
                <Fact label="Version">{data.version}</Fact>
                <Fact label="Source">
                  <ExternalLink href={data.source} />
                </Fact>
                <Fact label="Made by">
                  <ExternalLink href={data.publisher}>Beyond Essential Systems</ExternalLink>
                </Fact>
              </TableBody>
            </Table>
          </TableContainer>
          <Box sx={{ mt: 4 }}>
            <Typography variant="subtitle1" sx={{ fontWeight: 600, mb: 1 }}>
              Licence
            </Typography>
            <OwnLicence notice={data.notice} licence={data.licence} />
          </Box>
          <Box sx={{ mt: 4 }}>
            <Typography variant="subtitle1" sx={{ fontWeight: 600, mb: 1 }}>
              Runs alongside Seedling
            </Typography>
            <Infrastructure software={data.infrastructure} />
          </Box>
          <Box sx={{ mt: 4 }}>
            {data.listing ? (
              <Packages listing={data.listing} />
            ) : (
              <>
                <Typography variant="subtitle1" sx={{ fontWeight: 600, mb: 1 }}>
                  Third-party licences
                </Typography>
                {/* spec: LIC#package-contents */}
                <Typography variant="body2" sx={{ color: "text.secondary" }}>
                  This build carries no package listing.
                </Typography>
              </>
            )}
          </Box>
        </>
      )}
    </Box>
  );
}
