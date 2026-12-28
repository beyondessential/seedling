import type { CanopyDnsStatus } from "./types";

/** The hostnames Canopy has accepted a registration of, or may have, in hostname order. */
// spec: CDNS#records
export function acceptedHostnames(dns: CanopyDnsStatus | null | undefined): string[] {
  return (dns?.names ?? [])
    .filter((n) => n.held)
    .map((n) => n.hostname)
    .sort();
}
