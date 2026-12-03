import type { MetricsQueryParams, MetricsQueryResult } from "../lib/types";
import { useOiQuery, type OiQueryState } from "./useOi";

// spec: MTRM#range-queries
export function useMetricsQuery(params: MetricsQueryParams): OiQueryState<MetricsQueryResult> {
  return useOiQuery<MetricsQueryResult>("/metrics/query", params);
}

/** Runs one query per entry of `params`. The entries' number must not change
 *  over the life of the calling component, so that the hooks it runs keep
 *  their order. */
export function useMetricsQueries(
  params: MetricsQueryParams[],
): OiQueryState<MetricsQueryResult>[] {
  return params.map((p) => useMetricsQuery(p));
}
