/// Whether `hostname` is a name Caddy's automatic TLS handles with its
/// internal CA rather than ACME. Mirrors Caddy's own
/// `matchInternalHosts` heuristic for the cases we encounter:
///
/// - IP literals (v4 or v6).
/// - Single-label hostnames (no `.`), e.g. `internal-api`.
/// - `.localhost`, `.local`, `.internal` TLDs (and the bare TLDs
///   themselves).
// spec: TLS#internal-name
pub fn is_caddy_internal(hostname: &str) -> bool {
    if hostname.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let lc = hostname.to_ascii_lowercase();
    if !lc.contains('.') {
        return true;
    }
    matches!(
        lc.rsplit('.').next(),
        Some("localhost" | "local" | "internal")
    )
}
