import { useCallback, useContext, useEffect, useRef, useState } from "react";
import { SessionContext } from "../components/SessionProvider";
import type { ConnectionFilter } from "../lib/connections";
import type { MeshConnection, MeshConnectionsPage } from "../lib/types";
import type { OiQueryError } from "./useOi";

const METHOD = "/mesh/connections/list";
const PAGE_SIZE = 100;

export interface ConnectionsError extends OiQueryError {
  /** Whether it was what the search asks for that was wrong. */
  refused: boolean;
}

/** The connection log as `filter` narrows it, the latest first. */
// spec: UI#connection-log
export function useConnections(filter: ConnectionFilter) {
  const { session } = useContext(SessionContext);
  const client = session?.client;
  const [connections, setConnections] = useState<MeshConnection[] | null>(null);
  const [more, setMore] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<ConnectionsError | null>(null);
  // Each read of the list from the top makes the reads before it stale.
  const reading = useRef(0);
  const asked = JSON.stringify(filter);

  const page = useCallback(
    async (params: { limit: number; before?: number }): Promise<MeshConnectionsPage> => {
      const failed = (message: string, refused = false): ConnectionsError => ({
        method: METHOD,
        message,
        refused,
      });
      if (!client) throw failed("not connected");
      const result = await client
        .request(METHOD, { ...(JSON.parse(asked) as ConnectionFilter), ...params })
        .catch((e: unknown) => {
          throw failed(e instanceof Error ? e.message : String(e));
        });
      if (result.ok) return result.value as MeshConnectionsPage;
      const { code, message } = result.error;
      throw failed(`[${code}] ${message}`, code === "requirements_invalid");
    },
    [client, asked],
  );

  const read = useCallback(
    async (before?: number) => {
      if (before === undefined) reading.current += 1;
      const turn = reading.current;
      setLoading(true);
      try {
        const found = await page({ limit: PAGE_SIZE, ...(before !== undefined && { before }) });
        if (turn !== reading.current) return;
        setConnections((listed) =>
          before === undefined ? found.connections : [...(listed ?? []), ...found.connections],
        );
        setMore(found.more);
        setError(null);
      } catch (e) {
        if (turn === reading.current) setError(e as ConnectionsError);
      } finally {
        if (turn === reading.current) setLoading(false);
      }
    },
    [page],
  );

  const reload = useCallback(() => void read(), [read]);
  useEffect(() => {
    if (!client) return;
    setConnections(null);
    reload();
  }, [client, reload]);

  const last = connections?.at(-1)?.connection_id;
  const loadOlder = useCallback(() => {
    if (last !== undefined) void read(last);
  }, [last, read]);

  return { connections, more, loading, error, reload, loadOlder, page };
}
