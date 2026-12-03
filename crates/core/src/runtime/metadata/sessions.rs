//! Sessions with the metadata endpoint.
//!
//! A session token is a MAC, under a key generated at each start of the
//! runtime and held only in memory, over the pod network the token was
//! obtained from and when it expires, both of which the token carries. A
//! token is checked by computing the MAC again for the pod network the
//! connection presenting it arrives from, so no table of sessions is kept,
//! and a restart of the runtime ends every session.

use std::{net::Ipv6Addr, sync::Arc};

use axum::{
    Extension,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use ipnet::Ipv6Net;
use rand::Rng as _;
use sha2::Sha256;

use super::{Peer, problem::Problem};
use crate::system::translate::proxy::POD_NETWORK_PREFIX_LEN;

/// The header a caller names how long a new session token is to last in.
pub const TTL_HEADER: &str = "metadata-token-ttl";

/// The header a caller presents its session token in.
pub const TOKEN_HEADER: &str = "metadata-token";

/// The longest a session token may last, in seconds.
const MAX_TTL_SECS: u64 = 21_600;

const NETWORK_LEN: usize = 16;
const EXPIRY_LEN: usize = 8;
const MAC_LEN: usize = 32;
const TOKEN_LEN: usize = NETWORK_LEN + EXPIRY_LEN + MAC_LEN;

/// The current time, as the sessions see it.
pub type Clock = Arc<dyn Fn() -> jiff::Timestamp + Send + Sync>;

/// The pod network `source` lies in.
pub fn pod_network_of(source: Ipv6Addr) -> Ipv6Net {
    Ipv6Net::new(source, POD_NETWORK_PREFIX_LEN)
        .expect("a pod network's prefix length is a valid IPv6 prefix length")
        .trunc()
}

/// Mints and checks session tokens under this run's key.
#[derive(Clone)]
pub struct Sessions {
    key: Arc<[u8; 32]>,
    clock: Clock,
}

impl std::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sessions").finish_non_exhaustive()
    }
}

impl Sessions {
    /// Sessions under a new random key, on the system clock.
    pub fn generate() -> Self {
        let mut key = [0u8; 32];
        rand::rng().fill_bytes(&mut key);
        Self::new(key, Arc::new(jiff::Timestamp::now))
    }

    pub fn new(key: [u8; 32], clock: Clock) -> Self {
        Self {
            key: Arc::new(key),
            clock,
        }
    }

    fn mac(&self, network: &Ipv6Net, expiry: i64) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&*self.key)
            .expect("HMAC takes a key of any length");
        mac.update(&network.network().octets());
        mac.update(&expiry.to_be_bytes());
        mac
    }

    /// A new session token valid from `network` for `ttl_secs` seconds.
    // spec: META#sessions
    pub fn mint(&self, network: &Ipv6Net, ttl_secs: u64) -> String {
        let ttl = i64::try_from(ttl_secs).expect("a session's lifetime is bounded");
        let expiry = (self.clock)().as_second().saturating_add(ttl);
        let mut token = Vec::with_capacity(TOKEN_LEN);
        token.extend_from_slice(&network.network().octets());
        token.extend_from_slice(&expiry.to_be_bytes());
        token.extend_from_slice(&self.mac(network, expiry).finalize().into_bytes());
        URL_SAFE_NO_PAD.encode(token)
    }

    /// Whether `token` is a session token this run minted for `network` that
    /// has yet to expire.
    // spec: META#sessions
    pub fn is_valid(&self, token: &str, network: &Ipv6Net) -> bool {
        let Ok(token) = URL_SAFE_NO_PAD.decode(token.trim()) else {
            return false;
        };
        if token.len() != TOKEN_LEN {
            return false;
        }
        let (carried_network, rest) = token.split_at(NETWORK_LEN);
        let (expiry, mac) = rest.split_at(EXPIRY_LEN);
        if carried_network != network.network().octets() {
            return false;
        }
        let expiry = i64::from_be_bytes(expiry.try_into().expect("split at its length"));
        self.mac(network, expiry).verify_slice(mac).is_ok()
            && (self.clock)().as_second() < expiry
    }

    /// Whether a request from `network` carries a valid session token.
    pub fn admits(&self, headers: &HeaderMap, network: &Ipv6Net) -> bool {
        headers
            .get(TOKEN_HEADER)
            .and_then(|token| token.to_str().ok())
            .is_some_and(|token| self.is_valid(token, network))
    }
}

/// The lifetime a `Metadata-Token-TTL` header asks for, in seconds, or
/// `None` when it is absent, not a whole number, or out of bounds.
// spec: META#sessions
fn requested_ttl(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(TTL_HEADER)?.to_str().ok()?.trim();
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value
        .parse::<u64>()
        .ok()
        .filter(|ttl| (1..=MAX_TTL_SECS).contains(ttl))
}

/// `PUT /session`: a new session token for the pod network the connection
/// arrives from.
// spec: META#sessions
pub(super) async fn put_session(
    State(sessions): State<Sessions>,
    Extension(peer): Extension<Peer>,
    headers: HeaderMap,
) -> Response {
    let Some(ttl) = requested_ttl(&headers) else {
        return Problem::new(
            StatusCode::BAD_REQUEST,
            "/errors/session-ttl-invalid",
            "Session lifetime invalid",
            format!(
                "Name how many seconds the session token is to last, as a whole number from 1 \
                 to {MAX_TTL_SECS}, in the Metadata-Token-TTL header."
            ),
        )
        .into_response();
    };
    let token = sessions.mint(&peer.network, ttl);
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        token,
    )
        .into_response()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;

    /// A clock a test moves by hand, starting at `start` seconds.
    pub(crate) fn manual_clock(start: i64) -> (Clock, Arc<AtomicI64>) {
        let now = Arc::new(AtomicI64::new(start));
        let clock = {
            let now = Arc::clone(&now);
            Arc::new(move || jiff::Timestamp::from_second(now.load(Ordering::SeqCst)).unwrap())
        };
        (clock, now)
    }

    fn network(addr: &str) -> Ipv6Net {
        pod_network_of(addr.parse().unwrap())
    }

    // spec: META#sessions
    #[test]
    fn a_token_is_valid_from_the_pod_network_it_was_minted_for() {
        let (clock, _) = manual_clock(1_000);
        let sessions = Sessions::new([7; 32], clock);
        let token = sessions.mint(&network("fd5e:1:2:301::5"), 60);
        assert!(sessions.is_valid(&token, &network("fd5e:1:2:301::9")));
    }

    // spec: META#sessions
    #[test]
    fn a_token_is_refused_from_another_pod_network() {
        let (clock, _) = manual_clock(1_000);
        let sessions = Sessions::new([7; 32], clock);
        let token = sessions.mint(&network("fd5e:1:2:301::5"), 60);
        assert!(!sessions.is_valid(&token, &network("fd5e:1:2:302::5")));
    }

    // spec: META#sessions
    #[test]
    fn a_token_is_refused_once_its_lifetime_has_passed() {
        let (clock, now) = manual_clock(1_000);
        let sessions = Sessions::new([7; 32], clock);
        let net = network("fd5e:1:2:301::5");
        let token = sessions.mint(&net, 60);
        now.store(1_059, Ordering::SeqCst);
        assert!(sessions.is_valid(&token, &net));
        now.store(1_060, Ordering::SeqCst);
        assert!(!sessions.is_valid(&token, &net));
    }

    // spec: META#sessions
    #[test]
    fn a_token_from_another_run_is_refused() {
        let (clock, _) = manual_clock(1_000);
        let net = network("fd5e:1:2:301::5");
        let token = Sessions::new([7; 32], Arc::clone(&clock)).mint(&net, 60);
        assert!(!Sessions::new([8; 32], clock).is_valid(&token, &net));
    }

    // spec: META#sessions
    #[test]
    fn a_malformed_token_is_refused() {
        let (clock, _) = manual_clock(1_000);
        let sessions = Sessions::new([7; 32], clock);
        let net = network("fd5e:1:2:301::5");
        let token = sessions.mint(&net, 60);

        assert!(!sessions.is_valid("", &net));
        assert!(!sessions.is_valid("not a token!", &net));
        assert!(!sessions.is_valid(&token[..token.len() - 2], &net));
        assert!(!sessions.is_valid(&format!("{token}AA"), &net));

        // A token whose carried expiry was pushed back no longer matches its
        // MAC.
        let mut bytes = URL_SAFE_NO_PAD.decode(&token).unwrap();
        bytes[NETWORK_LEN + EXPIRY_LEN - 1] ^= 0x01;
        assert!(!sessions.is_valid(&URL_SAFE_NO_PAD.encode(&bytes), &net));
        let mut bytes = URL_SAFE_NO_PAD.decode(&token).unwrap();
        *bytes.last_mut().unwrap() ^= 0x01;
        assert!(!sessions.is_valid(&URL_SAFE_NO_PAD.encode(&bytes), &net));
    }

    // spec: META#sessions
    #[test]
    fn the_requested_lifetime_is_a_whole_number_of_seconds_within_bounds() {
        let ttl = |value: Option<&str>| {
            let mut headers = HeaderMap::new();
            if let Some(value) = value {
                headers.insert(TTL_HEADER, HeaderValue::from_str(value).unwrap());
            }
            requested_ttl(&headers)
        };
        assert_eq!(ttl(Some("1")), Some(1));
        assert_eq!(ttl(Some("21600")), Some(21_600));
        assert_eq!(ttl(Some(" 60 ")), Some(60));
        for refused in [
            None,
            Some(""),
            Some("0"),
            Some("21601"),
            Some("-5"),
            Some("+5"),
            Some("1.5"),
            Some("60s"),
            Some("99999999999999999999999"),
        ] {
            assert_eq!(ttl(refused), None, "{refused:?}");
        }
    }
}
