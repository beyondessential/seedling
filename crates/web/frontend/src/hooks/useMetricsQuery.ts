import type { MetricsQueryParams, MetricsQueryResult } from "../lib/types";
import { useOiQuery, type OiQueryState } from "./useOi";

// spec: MTRM#range-queries
export function useMetricsQuery(params: MetricsQueryParams): OiQueryState<MetricsQueryResult> {
  return useOiQuery<MetricsQueryResult>("/metrics/query", params);
}

/** Runs one query per entry of `params`. Hooks must keep their order across
 *  renders, so a caller must not change the entries' number while mounted:
 *  remount it instead, keyed on that number. */
export function useMetricsQueries(
  params: MetricsQueryParams[],
): OiQueryState<MetricsQueryResult>[] {
  return params.map((p) => useMetricsQuery(p));
}
