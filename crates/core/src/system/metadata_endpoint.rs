//! Whether the metadata endpoint is served, and when to try serving it again
//! while it is not.
//!
//! Until it is served, no workload container and no shell session may start,
//! so no container finds it missing at start-up. Serving it takes holding
//! its address on the host and a listener bound there. The listener is kept
//! with the service manager, so that across a restart of the runtime
//! connections wait in its backlog rather than being refused, and the next
//! run takes it back.
//!
//! The listener is bound before the service the runtime answers on it is
//! installed. Until then, connections wait in the backlog as they do across
//! a restart.
//!
//! Once served, the address is ensured again on each reconciliation pass, so
//! an address something else on the host removed is restored, and a failure
//! to restore it puts the endpoint back to not served.

use std::{
    net::{SocketAddr, SocketAddrV6, TcpListener},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use axum::{Router, serve::ListenerExt as _};

use crate::{
    runtime::{metadata::connections::Bounded, retry::Backoff},
    system::{DataPlane, MetadataSockets},
};

/// The port the endpoint is served at.
// spec: INFRA#metadata-endpoint-addressing
pub const PORT: u16 = 7895;

/// The delay after the first failed attempt.
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(5);

/// The longest delay between attempts. Attempts go on at this spacing for as
/// long as they keep failing.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(300);

/// Why the metadata endpoint is not served: an attempt failed, or none has
/// been made yet.
#[derive(Debug, Clone)]
pub struct MetadataEndpointDown(String);

impl std::fmt::Display for MetadataEndpointDown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the metadata endpoint cannot be served: {}", self.0)
    }
}

impl std::error::Error for MetadataEndpointDown {}

enum Standing {
    Served,
    Down {
        reason: String,
        /// The earliest the next attempt may run.
        next_attempt: Instant,
    },
}

/// The listener the endpoint is served on.
struct Bound {
    socket: TcpListener,
    /// Whether the service manager keeps it across a restart of the runtime.
    kept: bool,
    /// The task answering connections on it, once the service is installed.
    serving: Option<tokio::task::JoinHandle<()>>,
}

/// Whether the metadata endpoint is served.
pub struct MetadataEndpoint {
    addr: SocketAddrV6,
    sockets: Arc<dyn MetadataSockets>,
    service: OnceLock<Router>,
    // Held across an attempt, so concurrent callers wait for its outcome
    // rather than starting another.
    state: tokio::sync::Mutex<State>,
}

struct State {
    standing: Standing,
    /// The spacing between failed attempts.
    backoff: Backoff,
    bound: Option<Bound>,
}

impl MetadataEndpoint {
    /// The endpoint at `addr`, bound through `sockets`, served on `adopted`
    /// when the service manager handed back the listener an earlier run
    /// kept.
    pub fn new(
        addr: SocketAddrV6,
        sockets: Arc<dyn MetadataSockets>,
        adopted: Option<TcpListener>,
    ) -> Self {
        Self {
            addr,
            sockets,
            service: OnceLock::new(),
            state: tokio::sync::Mutex::new(State {
                standing: Standing::Down {
                    reason: "no attempt has been made yet".to_owned(),
                    next_attempt: Instant::now(),
                },
                backoff: Backoff::new(FIRST_RETRY_DELAY, MAX_RETRY_DELAY),
                bound: adopted.map(|socket| Bound {
                    socket,
                    kept: true,
                    serving: None,
                }),
            }),
        }
    }

    /// Answer connections with `service` from now on. A second service is
    /// ignored.
    pub async fn install_service(&self, service: Router) {
        if self.service.set(service).is_err() {
            tracing::error!("the metadata endpoint's service is installed already");
            return;
        }
        let mut state = self.state.lock().await;
        if let Some(bound) = &mut state.bound
            && let Err(e) = self.serve(bound)
        {
            Self::fail(&mut state, e);
        }
    }

    /// Serve the endpoint, unless it is served or the delay since the last
    /// failed attempt has yet to pass.
    ///
    /// Each failed attempt doubles the delay up to a fixed maximum, at which
    /// it stays, so attempts go on for as long as they fail.
    pub(crate) async fn ensure(
        &self,
        data_plane: &dyn DataPlane,
    ) -> Result<(), MetadataEndpointDown> {
        self.attempt(data_plane, false).await
    }

    /// As [`Self::ensure`], except that the address of an endpoint already
    /// served is ensured again, so an address something else on the host
    /// removed is restored. A failure counts as a failed attempt: the endpoint
    /// is down until an attempt succeeds.
    // spec: INFRA#metadata-endpoint-addressing
    pub(crate) async fn reassert(
        &self,
        data_plane: &dyn DataPlane,
    ) -> Result<(), MetadataEndpointDown> {
        self.attempt(data_plane, true).await
    }

    async fn attempt(
        &self,
        data_plane: &dyn DataPlane,
        reassert: bool,
    ) -> Result<(), MetadataEndpointDown> {
        let mut state = self.state.lock().await;
        match &state.standing {
            Standing::Served if !reassert => return Ok(()),
            Standing::Served => {}
            Standing::Down {
                reason,
                next_attempt,
            } => {
                if Instant::now() < *next_attempt {
                    return Err(MetadataEndpointDown(reason.clone()));
                }
            }
        }
        let was_served = matches!(state.standing, Standing::Served);
        match self.bring_up(&mut state, data_plane).await {
            Ok(()) => {
                state.standing = Standing::Served;
                state.backoff.reset();
                if !was_served {
                    tracing::info!(addr = %self.addr, "the metadata endpoint is served");
                }
                Ok(())
            }
            Err(reason) => Err(Self::fail(&mut state, reason)),
        }
    }

    fn fail(state: &mut State, reason: String) -> MetadataEndpointDown {
        let delay = state.backoff.failed();
        tracing::error!(
            error = %reason,
            retry_in = ?delay,
            "serving the metadata endpoint failed; no workload or shell session starts until \
             it is served"
        );
        state.standing = Standing::Down {
            reason: reason.clone(),
            next_attempt: Instant::now() + delay,
        };
        MetadataEndpointDown(reason)
    }

    async fn bring_up(&self, state: &mut State, data_plane: &dyn DataPlane) -> Result<(), String> {
        // spec: INFRA#metadata-endpoint-addressing
        data_plane
            .ensure_metadata_address()
            .await
            .map_err(|e| format!("holding its address failed: {e}"))?;
        let bound = match &mut state.bound {
            Some(bound) => bound,
            None => {
                let socket = self
                    .sockets
                    .bind(self.addr)
                    .map_err(|e| format!("binding its listener at {} failed: {e}", self.addr))?;
                state.bound.insert(Bound {
                    socket,
                    kept: false,
                    serving: None,
                })
            }
        };
        // spec: INFRA#metadata-endpoint-addressing
        // A listener the service manager does not keep is still served; it
        // is kept the next time round, and until then a restart of the
        // runtime refuses connections rather than holding them.
        if !bound.kept {
            match self.sockets.keep(&bound.socket) {
                Ok(()) => bound.kept = true,
                Err(e) => tracing::warn!(
                    error = %e,
                    "could not keep the metadata endpoint's listener across a restart of the \
                     runtime; trying again on the next pass"
                ),
            }
        }
        self.serve(bound)
    }

    /// Answer connections on `bound` with the service, once it is installed,
    /// unless they are being answered already.
    fn serve(&self, bound: &mut Bound) -> Result<(), String> {
        let Some(service) = self.service.get() else {
            return Ok(());
        };
        if let Some(serving) = &bound.serving {
            if !serving.is_finished() {
                return Ok(());
            }
            tracing::error!("the metadata endpoint stopped answering connections; starting again");
        }
        let socket = bound
            .socket
            .try_clone()
            .and_then(|socket| {
                socket.set_nonblocking(true)?;
                tokio::net::TcpListener::from_std(socket)
            })
            .map_err(|e| format!("taking up its listener failed: {e}"))?;
        let service = service
            .clone()
            .into_make_service_with_connect_info::<SocketAddr>();
        // spec: META#callers
        // Tapping the listener, which leaves each connection as it is, gives
        // the service each connection's source address.
        let socket = Bounded::new(socket).tap_io(|_| {});
        bound.serving = Some(tokio::spawn(async move {
            if let Err(e) = axum::serve(socket, service).await {
                tracing::error!(error = %e, "the metadata endpoint stopped answering connections");
            }
        }));
        Ok(())
    }

    /// Whether the endpoint is served, as of the last attempt.
    pub(crate) async fn is_served(&self) -> bool {
        matches!(self.state.lock().await.standing, Standing::Served)
    }

    /// Let the next attempt run at once, whatever the delay.
    #[cfg(test)]
    pub(crate) async fn retry_now(&self) {
        if let Standing::Down { next_attempt, .. } = &mut self.state.lock().await.standing {
            *next_attempt = Instant::now();
        }
    }

    /// The address the listener is bound at, if it is bound.
    #[cfg(test)]
    pub(crate) async fn bound_at(&self) -> Option<SocketAddr> {
        let state = self.state.lock().await;
        state.bound.as_ref().map(|b| b.socket.local_addr().unwrap())
    }
}

/// The endpoint's address and port on the host with the node prefix
/// `node_prefix`.
pub fn endpoint_addr(node_prefix: &ipnet::Ipv6Net) -> SocketAddrV6 {
    SocketAddrV6::new(
        crate::system::translate::proxy::node_metadata_addr(node_prefix),
        PORT,
        0,
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        runtime::metadata::listener,
        system::stub::{StubDataPlane, StubMetadataSockets},
    };

    fn endpoint(sockets: &Arc<StubMetadataSockets>) -> MetadataEndpoint {
        MetadataEndpoint::new(
            endpoint_addr(&"fd5e:1:2::/48".parse().unwrap()),
            Arc::clone(sockets) as _,
            None,
        )
    }

    // spec: INFRA#metadata-endpoint-addressing
    #[tokio::test]
    async fn a_failed_attempt_is_retried_after_a_growing_delay_and_stops_once_served() {
        let plane = StubDataPlane::default();
        let sockets = Arc::new(StubMetadataSockets::default());
        let endpoint = endpoint(&sockets);

        plane.refuse_metadata_address(true);
        let Err(down) = endpoint.ensure(&plane).await else {
            panic!("served without its address");
        };
        assert!(down.to_string().contains("address"), "{down}");
        assert!(endpoint.ensure(&plane).await.is_err());
        assert_eq!(plane.metadata_address_ensures(), 1, "none inside the delay");
        assert_eq!(sockets.binds(), 0, "not bound without its address");

        let delay =
            |endpoint: &MetadataEndpoint| endpoint.state.try_lock().unwrap().backoff.delay();
        assert_eq!(delay(&endpoint), FIRST_RETRY_DELAY * 2);
        for _ in 0..10 {
            endpoint.retry_now().await;
            assert!(endpoint.ensure(&plane).await.is_err());
        }
        assert_eq!(
            delay(&endpoint),
            MAX_RETRY_DELAY,
            "the delay stays at the cap"
        );

        plane.refuse_metadata_address(false);
        sockets.refuse_binds(true);
        endpoint.retry_now().await;
        let Err(down) = endpoint.ensure(&plane).await else {
            panic!("served without a listener");
        };
        assert!(down.to_string().contains("binding"), "{down}");

        sockets.refuse_binds(false);
        endpoint.retry_now().await;
        assert!(endpoint.ensure(&plane).await.is_ok());
        assert!(endpoint.ensure(&plane).await.is_ok());
        assert_eq!(sockets.binds(), 2, "bound once, after the refused bind");
        assert_eq!(sockets.keeps(), 1, "kept once bound");
    }

    // spec: INFRA#metadata-endpoint-addressing
    #[tokio::test]
    async fn a_served_endpoint_has_its_address_ensured_again_and_is_down_when_that_fails() {
        let plane = StubDataPlane::default();
        let sockets = Arc::new(StubMetadataSockets::default());
        let endpoint = endpoint(&sockets);

        assert!(endpoint.reassert(&plane).await.is_ok());
        assert!(endpoint.reassert(&plane).await.is_ok());
        assert_eq!(
            plane.metadata_address_ensures(),
            2,
            "ensured on every reassert"
        );

        plane.refuse_metadata_address(true);
        assert!(endpoint.reassert(&plane).await.is_err());
        assert!(
            endpoint.ensure(&plane).await.is_err(),
            "down until an attempt succeeds"
        );

        plane.refuse_metadata_address(false);
        endpoint.retry_now().await;
        assert!(endpoint.ensure(&plane).await.is_ok());
        assert_eq!(sockets.binds(), 1, "the listener outlives its address");
    }

    // spec: INFRA#metadata-endpoint-addressing
    #[tokio::test]
    async fn an_adopted_listener_is_served_without_binding_or_keeping_another() {
        let plane = StubDataPlane::default();
        let sockets = Arc::new(StubMetadataSockets::default());
        let adopted = listener::bind("[::1]:0".parse().unwrap()).unwrap();
        let at = adopted.local_addr().unwrap();
        let endpoint = MetadataEndpoint::new(
            endpoint_addr(&"fd5e:1:2::/48".parse().unwrap()),
            Arc::clone(&sockets) as _,
            Some(adopted),
        );

        assert!(endpoint.ensure(&plane).await.is_ok());
        assert_eq!(endpoint.bound_at().await, Some(at));
        assert_eq!((sockets.binds(), sockets.keeps()), (0, 0));
    }

    #[tokio::test]
    async fn a_listener_not_kept_is_kept_on_a_later_pass() {
        let plane = StubDataPlane::default();
        let sockets = Arc::new(StubMetadataSockets::default());
        let endpoint = endpoint(&sockets);

        sockets.refuse_keeps(true);
        assert!(
            endpoint.reassert(&plane).await.is_ok(),
            "served all the same"
        );
        assert_eq!(sockets.keeps(), 1);

        sockets.refuse_keeps(false);
        assert!(endpoint.reassert(&plane).await.is_ok());
        assert!(endpoint.reassert(&plane).await.is_ok());
        assert_eq!(sockets.keeps(), 2, "tried until kept, and no more");
    }

    #[tokio::test]
    async fn connections_are_answered_once_the_service_is_installed() {
        let plane = StubDataPlane::default();
        let sockets = Arc::new(StubMetadataSockets::default());
        let endpoint = endpoint(&sockets);
        assert!(endpoint.ensure(&plane).await.is_ok());
        let at = endpoint.bound_at().await.unwrap();

        // Made before the service is installed, it waits in the backlog.
        let request = tokio::spawn(async move {
            reqwest::Client::new()
                .get(format!("http://{at}/"))
                .send()
                .await
                .map(|response| response.status())
        });
        tokio::task::yield_now().await;
        endpoint
            .install_service(Router::new().route("/", axum::routing::get(|| async { "up" })))
            .await;

        assert_eq!(request.await.unwrap().unwrap(), axum::http::StatusCode::OK);
    }
}
