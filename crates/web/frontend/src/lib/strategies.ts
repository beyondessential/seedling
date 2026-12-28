import type { SiteIngressTlsProvider, TlsPolicyStrategy, TlsStrategy } from "./types";

export const STRATEGY_LABEL: Record<TlsStrategy, string> = {
  tailscale: "Tailscale",
  internal: "Internal CA",
  canopy: "Canopy",
  acme: "ACME DNS-01",
  http01: "ACME HTTP-01",
};

export const TLS_MODE_LABEL: Record<SiteIngressTlsProvider, string> = {
  ...STRATEGY_LABEL,
  auto: "Auto",
  none: "No TLS",
};

const NO_FALLBACK = "No fallback to another strategy";

/** What choosing a mode, or pinning to a strategy, means. */
export const TLS_MODE_HELP: Partial<Record<SiteIngressTlsProvider, string>> = {
  auto: `The first that applies of ${STRATEGY_LABEL.canopy}, ${STRATEGY_LABEL.acme} and ${STRATEGY_LABEL.http01}`,
  canopy: NO_FALLBACK,
  acme: NO_FALLBACK,
  http01: NO_FALLBACK,
  internal: "Clients must trust this host's CA",
};

/** The strategies a policy can name, in the order they are offered. */
export const POLICY_STRATEGIES: TlsPolicyStrategy[] = ["canopy", "acme", "http01", "internal"];

/** The modes a manual site ingress can take, in the order they are offered. */
export const MANUAL_TLS_MODES: SiteIngressTlsProvider[] = ["auto", ...POLICY_STRATEGIES, "none"];

/** Whether the ingress proxy, rather than the runtime, carries a strategy out. */
export function isProxyStrategy(strategy: TlsStrategy): boolean {
  return strategy === "http01" || strategy === "internal";
}
