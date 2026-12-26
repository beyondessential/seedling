/** How long ago `ts` (RFC 3339) was, coarsely: "42s ago", "3h ago". */
export function formatRelative(ts: string): string {
  const delta = Date.now() - new Date(ts).getTime();
  if (delta < 0) return "in the future";
  const secs = Math.floor(delta / 1000);
  if (secs < 60) return `${secs}s ago`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  return `${days}d ago`;
}

/** How long until `ts` (RFC 3339), as coarsely as `formatRelative`: "in 21h". */
export function formatUntil(ts: string): string {
  const mins = Math.floor((new Date(ts).getTime() - Date.now()) / 60_000);
  if (mins < 0) return "expired";
  if (mins < 1) return "in under a minute";
  if (mins < 60) return `in ${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 48) return `in ${hours}h`;
  return `in ${Math.floor(hours / 24)}d`;
}

/** A time in seconds since the Unix epoch, as the TLS methods give them. */
export function formatUnixTime(unix: number | null): string {
  if (!unix) return "—";
  return new Date(unix * 1000).toLocaleString();
}
