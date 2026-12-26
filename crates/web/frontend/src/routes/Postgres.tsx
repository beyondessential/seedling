import AddIcon from "@mui/icons-material/Add";
import RefreshIcon from "@mui/icons-material/Refresh";
import { Box, CircularProgress, Divider, Stack, Typography } from "@mui/material";
import { useCallback, useEffect, useState } from "react";
import { IconActionButton, SolidActionButton } from "../components/ActionButton";
import { OiErrorAlert } from "../components/OiErrorAlert";
import { CatalogSection } from "../components/postgres/CatalogSection";
import { CreateClusterDialog } from "../components/postgres/ClusterDialogs";
import { ClusterSection } from "../components/postgres/ClusterSection";
import { ClusterTable } from "../components/postgres/ClusterTable";
import { PostgresBudget } from "../components/postgres/PostgresBudget";
import { UnmappedDatabases } from "../components/postgres/UnmappedDatabases";
import { useEventRefresh } from "../hooks/useEventRefresh";
import { useOiQuery } from "../hooks/useOi";
import {
  clusterDatabases,
  clusterHeld,
  isPostgresEvent,
  unmappedDatabases,
  unsettledSignature,
} from "../lib/postgres";
import type {
  PostgresBudget as Budget,
  PostgresCatalog,
  PostgresCluster,
  PostgresDatabase,
  PostgresHeldDatabase,
} from "../lib/types";

/** How long the view waits before reading the listings again while a cluster
 *  is starting or a mapped database is not yet ready, neither of which has an
 *  event. The wait doubles up to MAX_POLL_MS while what it is waiting on
 *  stands unchanged, and starts again at POLL_MS as soon as any of it moves,
 *  so a database that will not become ready settles into an occasional check
 *  rather than reading twice every five seconds for as long as the view is
 *  open. */
const POLL_MS = 5000;
const MAX_POLL_MS = 60_000;

// spec: UI#postgres
export default function Postgres() {
  const clusters = useOiQuery<PostgresCluster[]>("/postgres/clusters/list", {});
  const budget = useOiQuery<Budget>("/postgres/budget/get", {});
  const databases = useOiQuery<PostgresDatabase[]>("/postgres/databases/list", {});
  const held = useOiQuery<PostgresHeldDatabase[]>("/postgres/held/list", {});
  const catalog = useOiQuery<PostgresCatalog>("/postgres/catalog/list", {});
  const [creating, setCreating] = useState(false);

  const refetchClusters = clusters.refetch;
  const refetchBudget = budget.refetch;
  const refetchDatabases = databases.refetch;
  const refetchHeld = held.refetch;
  const refetchCatalog = catalog.refetch;
  const pollClusters = clusters.refetchInBackground;
  const pollDatabases = databases.refetchInBackground;
  const reload = useCallback(() => {
    refetchClusters();
    refetchBudget();
    refetchDatabases();
    refetchHeld();
    refetchCatalog();
  }, [refetchClusters, refetchBudget, refetchDatabases, refetchHeld, refetchCatalog]);

  useEventRefresh(reload, isPostgresEvent);

  // spec: UI#postgres
  // A cluster's state and a database's readiness change with no event, so the
  // view reads them again until neither is waiting on anything. A read that
  // failed is waiting on nothing: there is no state to follow until it is read.
  const unsettled =
    clusters.data === null || databases.data === null
      ? null
      : unsettledSignature(clusters.data, databases.data);
  useEffect(() => {
    if (unsettled === null) return;
    let stopped = false;
    let wait = POLL_MS;
    let timer: ReturnType<typeof setTimeout>;
    const schedule = () => {
      if (!stopped) timer = setTimeout(tick, wait);
    };
    const tick = () => {
      // A hidden tab is not being watched, so nothing is read until it is
      // shown again, as the event refresh also defers. The wait does not grow
      // meanwhile, so a tab brought back reads promptly.
      if (document.hidden) {
        schedule();
        return;
      }
      pollClusters();
      pollDatabases();
      wait = Math.min(wait * 2, MAX_POLL_MS);
      schedule();
    };
    schedule();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [unsettled, pollClusters, pollDatabases]);

  const loading =
    clusters.loading || budget.loading || databases.loading || held.loading || catalog.loading;
  const errors = [
    clusters.error,
    budget.error,
    databases.error,
    held.error,
    catalog.error,
  ].filter((e) => e !== null);
  const clusterList = clusters.data ?? [];
  // A read that failed stays null rather than becoming an empty list, so a
  // failure never reads as nothing being there.
  const databaseList = databases.data;
  const heldList = held.data;

  return (
    <Box sx={{ p: 3, maxWidth: 1100, mx: "auto" }}>
      <Box sx={{ display: "flex", alignItems: "center", mb: 2, gap: 1 }}>
        <Typography variant="h5" sx={{ flexGrow: 1 }}>
          Postgres
        </Typography>
        <IconActionButton safety="read" tooltip="Refresh" onClick={reload} disabled={loading}>
          <RefreshIcon />
        </IconActionButton>
      </Box>

      {/* A failed read leaves what was last read in place, with its error above. */}
      <Stack spacing={1} sx={{ mb: errors.length > 0 ? 2 : 0 }}>
        {errors.map((e) => (
          <OiErrorAlert key={e.method} error={e} />
        ))}
      </Stack>
      {loading && !clusters.data && (
        <Box sx={{ display: "flex", justifyContent: "center", mt: 4 }}>
          <CircularProgress />
        </Box>
      )}

      <Stack spacing={3} divider={<Divider flexItem />}>
        {budget.data && <PostgresBudget budget={budget.data} onChanged={reload} />}

        {clusters.data && (
          <Box>
            <Box sx={{ display: "flex", alignItems: "center", mb: 1 }}>
              <Typography variant="h6" sx={{ flexGrow: 1 }}>
                Clusters
              </Typography>
              <SolidActionButton
                safety="write"
                size="small"
                startIcon={<AddIcon />}
                onClick={() => setCreating(true)}
              >
                New
              </SolidActionButton>
            </Box>
            <ClusterTable clusters={clusterList} onChanged={reload} />
          </Box>
        )}

        {clusterList.map((c) => (
          <ClusterSection
            key={c.name}
            cluster={c}
            databases={databaseList === null ? null : clusterDatabases(databaseList, c.name)}
            held={heldList === null ? null : clusterHeld(heldList, c.name)}
            clusters={clusterList}
            onChanged={reload}
          />
        ))}

        {databaseList !== null && clusters.data && (
          <UnmappedDatabases
            databases={unmappedDatabases(databaseList)}
            held={heldList}
            clusters={clusterList}
            onChanged={reload}
          />
        )}

        {catalog.data && <CatalogSection catalog={catalog.data} onChanged={reload} />}
      </Stack>

      {creating && (
        <CreateClusterDialog
          onDone={() => {
            setCreating(false);
            reload();
          }}
          onClose={() => setCreating(false)}
        />
      )}
    </Box>
  );
}
