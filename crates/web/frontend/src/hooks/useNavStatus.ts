import { useMemo } from "react";
import type { PeerElevation } from "../components/SafetyModeSwitcher";
import { useSessionContext } from "../components/SessionProvider";
import type { ConnectedClients, FaultRecord, HeldVolume, SeedlingEvent } from "../lib/types";
import { useEventRefresh } from "./useEventRefresh";
import { useOiQuery, type OiQueryError } from "./useOi";

interface StatusSummary {
  hostname: string;
  version: string;
}

const isFaultEvent = (ev: SeedlingEvent) =>
  ev.type === "FaultFiled" || ev.type === "FaultCleared";

const isSessionEvent = (ev: SeedlingEvent) =>
  ev.type === "WebSessionStarted" ||
  ev.type === "WebSessionStopped" ||
  ev.type === "WebSessionModeChanged";

// The backend emits HeldVolumeCreated whenever a volume is placed into the
// held state (app-script updates, backend-migration, operator-triggered site
// volume deletion), HeldVolumeDeleted when an operator confirms final
// removal, and HeldVolumeRestored when a held volume is restored as a fresh
// site volume.
const isHeldVolumeEvent = (ev: SeedlingEvent) =>
  ev.type === "HeldVolumeCreated" ||
  ev.type === "HeldVolumeDeleted" ||
  ev.type === "HeldVolumeRestored" ||
  ev.type === "AppUpdated";

export interface NavStatus {
  hostname: string | null;
  faults: number;
  heldVolumes: number;
  webSessions: number;
  /** What could not be read, so that a count missing from it is not taken for
   *  none. */
  failed: OiQueryError[];
  peerElevation: PeerElevation;
}

/** What the navigation shows of the host, kept current from the event feed. */
export function useNavStatus(): NavStatus {
  const { webSessionId } = useSessionContext();
  const { data: status } = useOiQuery<StatusSummary>("/server/status", {});
  const faults = useOiQuery<FaultRecord[]>("/faults/list", {});
  const clients = useOiQuery<ConnectedClients>("/connected-clients/list", {});
  const held = useOiQuery<HeldVolume[]>("/volumes/held/list", {});
  useEventRefresh(faults.refetch, isFaultEvent);
  useEventRefresh(clients.refetch, isSessionEvent);
  useEventRefresh(held.refetch, isHeldVolumeEvent);

  // spec: UI#guarded-controls
  // Our own session is left out, so raising our own mode does not flag it to
  // ourselves. Its id is known once the first heartbeat is answered.
  const web = clients.data?.web;
  const peerElevation = useMemo<PeerElevation>(() => {
    const peers = (web ?? []).filter((s) => s.id !== webSessionId);
    const inMode = (mode: string) => peers.filter((s) => s.safety_mode === mode).length;
    const dangerousCount = inMode("dangerous");
    const writeCount = inMode("write");
    return {
      tier: dangerousCount > 0 ? "dangerous" : writeCount > 0 ? "write" : null,
      writeCount,
      dangerousCount,
    };
  }, [web, webSessionId]);

  return {
    hostname: status?.hostname || null,
    faults: faults.data?.length ?? 0,
    heldVolumes: held.data?.length ?? 0,
    // spec: UI#connected-clients
    webSessions: web?.length ?? 0,
    // spec: UI#navigation
    failed: [faults.error, clients.error, held.error].filter((e) => e !== null),
    peerElevation,
  };
}
