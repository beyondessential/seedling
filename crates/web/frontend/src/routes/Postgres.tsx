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
import { clusterDatabases, isPostgresEvent, isSettled, unmappedDatabases } from "../lib/postgres";
import type {
  PostgresBudget as Budget,
  PostgresCatalog,
  PostgresCluster,
  PostgresDatabase,
} from "../lib/types";

/** How often the listings are read again while a cluster is starting or a
 *  mapped database is not yet ready, neither of which has an event. */
const POLL_MS = 5000;

// spec: UI#postgres
export default function Postgres() {
  const clusters = useOiQuery<PostgresCluster[]>("/postgres/clusters/list", {});
  const budget = useOiQuery<Budget>("/postgres/budget/get", {});
  const databases = useOiQuery<PostgresDatabase[]>("/postgres/databases/list", {});
  const catalog = useOiQuery<PostgresCatalog>("/postgres/catalog/list", {});
  const [creating, setCreating] = useState(false);

  const refetchClusters = clusters.refetch;
  const refetchBudget = budget.refetch;
  const refetchDatabases = databases.refetch;
  const refetchCatalog = catalog.refetch;
  const reload = useCallback(() => {
    refetchClusters();
    refetchBudget();
    refetchDatabases();
    refetchCatalog();
  }, [refetchClusters, refetchBudget, refetchDatabases, refetchCatalog]);

  useEventRefresh(reload, isPostgresEvent);

  // spec: UI#postgres
  // A cluster's state and a database's readiness change with no event, so the
  // view reads them again until both have settled.
  const settled =
    clusters.data === null || databases.data === null
      ? true
      : isSettled(clusters.data, databases.data);
  useEffect(() => {
    if (settled) return;
    const timer = setInterval(() => {
      refetchClusters();
      refetchDatabases();
    }, POLL_MS);
    return () => clearInterval(timer);
  }, [settled, refetchClusters, refetchDatabases]);

  const loading = clusters.loading || budget.loading || databases.loading || catalog.loading;
  const errors = [clusters.error, budget.error, databases.error, catalog.error].filter(
    (e) => e !== null,
  );
  const clusterList = clusters.data ?? [];
  // A read that failed stays null rather than becoming an empty list, so a
  // failure never reads as nothing being there.
  const databaseList = databases.data;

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
            clusters={clusterList}
            onChanged={reload}
          />
        ))}

        {databaseList !== null && clusters.data && (
          <UnmappedDatabases
            databases={unmappedDatabases(databaseList)}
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
